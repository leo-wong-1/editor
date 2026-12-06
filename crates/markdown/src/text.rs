use std::fmt;
use std::fmt::Display;
use std::fmt::Formatter;

/// Returns true if the URL starts with a URI scheme (RFC 3986 §3.1).
fn has_uri_scheme(url: &str) -> bool {
    let mut chars = url.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
            return false;
        }
    }
    false
}

/// Splits a relative URL into its path and `#fragment` parts.
/// Absolute URLs are returned as-is with no fragment.
pub fn split_local_url_fragment(url: &str) -> (&str, Option<&str>) {
    if has_uri_scheme(url) {
        return (url, None);
    }
    match url.find('#') {
        Some(pos) => {
            let path = &url[..pos];
            let fragment = &url[pos + 1..];
            (path, if fragment.is_empty() { None } else { Some(fragment) })
        }
        None => (url, None),
    }
}

pub fn source_position_from_fragment(fragment: &str) -> Option<(u32, u32)> {
    let fragment = fragment.strip_prefix('L').unwrap_or(fragment);
    let fragment = fragment.split_once('-').map_or(fragment, |(start, _)| start);
    let (line, column) = match fragment.split_once([',', ':', 'C']) {
        Some((line, column)) => (line, Some(column)),
        None => (fragment, None),
    };
    let line = line.parse::<u32>().ok()?.checked_sub(1)?;
    let column =
        column.and_then(|column| column.parse::<u32>().ok()).and_then(|column| column.checked_sub(1)).unwrap_or(0);
    Some((line, column))
}

/// All whitespace becomes one space; escaping roundtrips through pulldown-cmark for text with
/// no other whitespace. In tables, escape `|` as `\|` in the input.
pub struct MarkdownInlineCode<'a>(pub &'a str);

impl Display for MarkdownInlineCode<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        // Adapted from pulldown-cmark-to-cmark 20.0.0 (Apache 2.0, as this crate) to handle all
        // whitespace, as it expects pulldown-cmark's `Code` events.

        let mut all_whitespace = true;
        let text = self
            .0
            .chars()
            .map(|c| {
                if c.is_whitespace() {
                    ' '
                } else {
                    all_whitespace = false;
                    c
                }
            })
            .collect::<String>();

        // When inline code has leading and trailing ' ' characters, additional space is needed
        // to escape it, unless all characters are space.
        if all_whitespace {
            write!(formatter, "`{text}`")
        } else {
            // More backticks are needed to delimit the inline code than the maximum number of
            // backticks in a consecutive run.
            let backticks = "`".repeat(count_max_consecutive_chars(&text, '`') + 1);
            let space = match text.as_bytes() {
                // Space needed to separate backtick, or to escape inner space.
                &[b'`', ..] | &[.., b'`'] | &[b' ', .., b' '] => " ",
                _ => "",
            };
            write!(formatter, "{backticks}{space}{text}{space}{backticks}")
        }
    }
}

// Copied from pulldown-cmark-to-cmark 20.0.0 with changed names; Apache License 2.0, as this
// code.
fn count_max_consecutive_chars(text: &str, search: char) -> usize {
    let mut in_search_chars = false;
    let mut max_count = 0;
    let mut cur_count = 0;

    for ch in text.chars() {
        if ch == search {
            cur_count += 1;
            in_search_chars = true;
        } else if in_search_chars {
            max_count = max_count.max(cur_count);
            cur_count = 0;
            in_search_chars = false;
        }
    }
    max_count.max(cur_count)
}

#[cfg(test)]
mod tests {
    use super::MarkdownInlineCode;
    use super::source_position_from_fragment;
    use super::split_local_url_fragment;

    #[test]
    fn split_local_url_fragment_ignores_absolute_urls() {
        assert_eq!(split_local_url_fragment("a.md#intro"), ("a.md", Some("intro")));
        assert_eq!(split_local_url_fragment("a.md#"), ("a.md", None));
        assert_eq!(split_local_url_fragment("a.md"), ("a.md", None));
        assert_eq!(split_local_url_fragment("https://x.com/a#b"), ("https://x.com/a#b", None));
    }

    #[test]
    fn source_position_from_fragment_is_zero_based() {
        assert_eq!(source_position_from_fragment("L10"), Some((9, 0)));
        assert_eq!(source_position_from_fragment("L3C4"), Some((2, 3)));
        assert_eq!(source_position_from_fragment("3:4-5"), Some((2, 3)));
        assert_eq!(source_position_from_fragment("L0"), None);
        assert_eq!(source_position_from_fragment("intro"), None);
    }

    #[test]
    fn markdown_inline_code_picks_enough_backticks() {
        assert_eq!(MarkdownInlineCode("a\tb").to_string(), "`a b`");
        assert_eq!(MarkdownInlineCode("a\nb").to_string(), "`a b`");
        assert_eq!(MarkdownInlineCode("a`b").to_string(), "``a`b``");
        assert_eq!(MarkdownInlineCode("`a").to_string(), "`` `a ``");
        assert_eq!(MarkdownInlineCode("  ").to_string(), "`  `");
    }
}
