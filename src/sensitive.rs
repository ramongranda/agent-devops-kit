//! Shared credential checks for CI excerpts and persisted diagnostic solutions.
use regex::Regex;
use std::sync::LazyLock;

static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)authorization|bearer\s+|basic\s+[a-z0-9+/]{8}|password|passwd|secret|",
        r"api[_-]?key|cookie|private key|\bkey\s*[:=]|gh[pousr]_|github_pat_|glpat-|",
        r"xox[baprs]-|npm_[a-z0-9]{20}|AKIA[A-Z0-9]{16}|https?://[^/\s]+@|",
        r"\beyJ[\w-]+\.[\w-]+\.[\w-]+",
    ))
    .unwrap()
});
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bunexpected[ \t]+token\b|token").unwrap());
static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-zA-Z0-9_+/=-]{40,}").unwrap());

// A bare hexadecimal credential can have exactly the length of a Git ID.
// Only recognize hashes introduced by a revision label or Git operation.
static REVISION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:commit|revision|sha(?:-?1|-?256)?|github_sha|git_commit|ci_commit_sha|checkout|checking out|revert|cherry-pick|head(?: is now at)?)\s*[:=]?\s*$").unwrap()
});

fn diagnostic(prefix: &str, value: &str) -> bool {
    if let Some((label, sha)) = value.split_once('=') {
        return !label.is_empty()
            && REVISION.find(label).is_some_and(|m| m.start() == 0)
            && crate::revision::is_sha(sha);
    }
    if crate::revision::is_sha(value) {
        return REVISION.is_match(prefix);
    }
    // A long path is not a single opaque value. Keep the fallback for long
    // individual components, encoded blobs and URLs.
    value.starts_with('/')
        && !value.contains('+')
        && !value.contains("//")
        && value[1..].contains('/')
        && value.split('/').all(|part| part.len() < 40)
}

pub(crate) fn contains(text: &str) -> bool {
    CREDENTIAL.is_match(text)
        || TOKEN.find_iter(text).any(|m| {
            m.as_str().eq_ignore_ascii_case("token")
                || text[m.end()..].trim_start().starts_with(['=', ':'])
        })
        || LONG
            .find_iter(text)
            .any(|m| !diagnostic(&text[..m.start()], m.as_str()))
}
