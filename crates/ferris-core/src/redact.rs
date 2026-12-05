//! Credentials kept out of what is shown or logged.

use std::borrow::Cow;

/// Masks the user part of every URL: `https://me:token@host/x` →
/// `https://***@host/x`. Either half can be a token, so both go. Query
/// values whose names look like secrets go too: `?access_token=***`.
pub fn redact(text: &str) -> Cow<'_, str> {
    if !text.contains("://") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let url_end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '>' | ')'))
            .unwrap_or(tail.len());
        // The authority runs to the next '/', '?', '#' or the URL's end.
        let end = tail[..url_end].find(['/', '?', '#']).unwrap_or(url_end);
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(user_end) => {
                out.push_str("***");
                out.push_str(&authority[user_end..]);
            }
            None => out.push_str(authority),
        }
        let path = &tail[end..url_end];
        match path.split_once('?') {
            Some((before, query)) => {
                out.push_str(before);
                out.push('?');
                out.push_str(&mask_query(query));
            }
            None => out.push_str(path),
        }
        rest = &tail[url_end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// `a=1&token=x#frag` → `a=1&token=***#frag`.
fn mask_query(query: &str) -> String {
    const SECRET: [&str; 7] = ["token", "key", "secret", "pass", "sig", "auth", "code"];
    let (query, fragment) = match query.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (query, None),
    };
    let mut out = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, _)) if SECRET.iter().any(|s| name.to_ascii_lowercase().contains(s)) => {
                format!("{name}=***")
            }
            _ => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&");
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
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
                "GET https://api.example.com/x?per_page=100&access_token=abc&X-Amz-Signature=f00#top failed",
                "GET https://api.example.com/x?per_page=100&access_token=***&X-Amz-Signature=***#top failed",
            ),
            (
                "https://u:p@host?private_key=k",
                "https://***@host?private_key=***",
            ),
            ("https://host/a?b=1", "https://host/a?b=1"),
            (
                "no urls here, user@example.com",
                "no urls here, user@example.com",
            ),
        ] {
            assert_eq!(redact(input), want, "{input}");
        }
    }
}
