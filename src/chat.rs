//! Text for the TeamSpeak chat.
//!
//! The chat renders BBCode (`[b]`, `[url=...]`) in TS3 and TS6, and TS6 also renders Markdown.
//! Text from outside the bot (YouTube titles, words the user typed) goes through
//! `escape` before it is put into a reply, so it can never format or link anything.

use std::borrow::Cow;

/// Placed after a backslash that stands right before a bracket, see `escape`.
const ZERO_WIDTH_SPACE: char = '\u{200B}';

/// The longest message TeamSpeak takes. Counted in bytes, which are never fewer than
/// characters, so it is safe whichever of the two the server counts.
pub const MAX_MESSAGE_LEN: usize = 1024;

/// Marks text that was cut.
const MORE: &str = "…";

/// Cuts `text` to `max_chars` characters, the last one becomes `MORE`.
/// Cut before `escape`, so an escaping backslash is never separated from its bracket.
pub fn shorten(text: &str, max_chars: usize) -> Cow<'_, str> {
    if fits(text, max_chars) {
        return Cow::Borrowed(text);
    }
    let end = text
        .char_indices()
        .nth(max_chars.saturating_sub(1))
        .map_or(text.len(), |(at, _)| at);
    Cow::Owned(format!("{}{MORE}", text[..end].trim_end()))
}

/// At most `max_chars` characters, without counting a long text to its end.
fn fits(text: &str, max_chars: usize) -> bool {
    text.chars().nth(max_chars).is_none()
}

/// `text` escaped (see `escape`) and cut so it has at most `max_chars` characters and
/// takes at most `max_bytes` bytes, escaping included. A cut ends in `MORE`, which counts
/// toward both limits. A character is never split, a cut may leave less than `max_bytes`.
pub fn fit(text: &str, max_chars: usize, max_bytes: usize) -> String {
    let escaped = escape(text);
    if fits(text, max_chars) && escaped.len() <= max_bytes {
        return escaped.into_owned();
    }
    let room = max_bytes.saturating_sub(MORE.len());
    let mut chars = text.char_indices().peekable();
    let (mut end, mut bytes) = (0, 0);
    for _ in 0..max_chars.saturating_sub(1) {
        let Some((at, c)) = chars.next() else { break };
        // What `escape` makes of it, counted high for a backslash whose bracket is cut off.
        let size = match c {
            '[' | ']' => 2,
            '\\' if matches!(chars.peek(), Some((_, '[' | ']'))) => 1 + ZERO_WIDTH_SPACE.len_utf8(),
            _ => c.len_utf8(),
        };
        if bytes + size > room {
            break;
        }
        bytes += size;
        end = at + c.len_utf8();
    }
    format!("{}{MORE}", escape(text[..end].trim_end()))
}

/// Joins `lines` into one message of at most `MAX_MESSAGE_LEN` bytes, with `tail` always
/// as its last line. Lines that do not fit are left out from the end and `MORE` stands for them.
pub fn message(lines: impl IntoIterator<Item = impl AsRef<str>>, tail: Option<String>) -> String {
    let reserve = reserve(tail.as_deref());
    let mut text = String::new();
    let mut cut = false;
    for line in lines {
        let line = line.as_ref();
        let separator = usize::from(!text.is_empty());
        if text.len() + separator + line.len() + reserve > MAX_MESSAGE_LEN {
            cut = true;
            break;
        }
        if separator == 1 {
            text.push('\n');
        }
        text.push_str(line);
    }
    for last in cut.then_some(MORE).into_iter().chain(tail.as_deref()) {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(last);
    }
    text
}

/// The bytes each of `lines` lines may take so that `message` keeps them all, with `tail`
/// as its last line. Zero when even that is too much, the lines are then left out.
pub fn line_budget(lines: usize, tail: Option<&str>) -> usize {
    (MAX_MESSAGE_LEN.saturating_sub(reserve(tail)) / lines.max(1)).saturating_sub(1)
}

/// What `message` keeps free for `tail` and for `MORE`, each on its own line.
fn reserve(tail: Option<&str>) -> usize {
    tail.map_or(0, |tail| tail.len() + 1) + MORE.len() + 1
}

/// Makes `[` and `]` plain text by putting `\` before them, checked by hand in TS3 and TS6:
/// the backslash is not shown, tags (also unclosed ones) and Markdown links `[text](url)`
/// stay plain text. Markdown emphasis (`**`, `_`) is left alone: it cannot link anywhere,
/// and a backslash before it shows up in TS3.
///
/// A backslash already right before a bracket (`x\[b]`) gets an invisible space after it,
/// so it cannot cancel the escaping backslash. Text without brackets is returned as it is.
pub fn escape(text: &str) -> Cow<'_, str> {
    if !text.contains(['[', ']']) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len() + 8);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '[' | ']' => {
                escaped.push('\\');
                escaped.push(c);
            }
            '\\' if matches!(chars.peek(), Some('[' | ']')) => {
                escaped.push(c);
                escaped.push(ZERO_WIDTH_SPACE);
            }
            _ => escaped.push(c),
        }
    }
    Cow::Owned(escaped)
}

/// `text`, escaped, as a link to `url` in BBCode, which TS3 and TS6 both render. A `url`
/// with a bracket or a space could end the tag early, it gives the text without a link.
pub fn link(url: &str, text: &str) -> String {
    let text = escape(text);
    if url.contains(|c: char| matches!(c, '[' | ']') || c.is_whitespace()) {
        return text.into_owned();
    }
    format!("[url={url}]{text}[/url]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_not_cut() {
        assert_eq!(shorten("Waterloo", 8), "Waterloo");
        assert!(matches!(shorten("Waterloo", 8), Cow::Borrowed(_)));
    }

    #[test]
    fn long_text_is_cut_to_the_limit_with_an_ellipsis() {
        assert_eq!(shorten("Dancing Queen", 8), "Dancing…");
        assert_eq!(shorten("Zażółć gęślą jaźń", 6), "Zażół…");
        assert_eq!(shorten("ab cd", 4), "ab…");
    }

    #[test]
    fn shorten_at_the_edges_of_its_limit() {
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("abcd", 3), "ab…");
        assert_eq!(shorten("ab", 1), "…");
        assert_eq!(shorten("ab", 0), "…");
        assert_eq!(shorten("", 0), "");
        assert_eq!(shorten("żółw", 3), "żó…");
    }

    #[test]
    fn fit_keeps_text_within_both_limits() {
        assert_eq!(fit("Waterloo", 50, 100), "Waterloo");
        assert_eq!(fit("Dancing Queen", 8, 100), "Dancing…");
        assert_eq!(fit("Dancing Queen", 50, 10), "Dancing…");
        assert_eq!(fit("한국어 노래 제목", 50, 13), "한국어…");
        let fitted = fit(&"가".repeat(50), 50, 60);
        assert!(fitted.len() <= 60, "{}", fitted.len());
        assert!(fitted.ends_with(MORE));
    }

    #[test]
    fn fit_counts_the_escaping() {
        assert_eq!(fit("[b]x", 50, 7), "\\[b\\]x");
        assert_eq!(fit("[b]xyz", 50, 8), "\\[b\\]xyz");
        assert_eq!(fit("[b]xyz", 50, 7), "\\[b…");
        let fitted = fit(&"[]".repeat(40), 50, 30);
        assert!(fitted.len() <= 30, "{}", fitted.len());
        assert!(!fitted.trim_end_matches(MORE).ends_with('\\'));
    }

    #[test]
    fn fit_never_splits_a_character() {
        for max_bytes in 0..20 {
            let fitted = fit("ż🎵ż🎵ż🎵ż🎵ż", 50, max_bytes);
            assert!(
                fitted.len() <= max_bytes.max(MORE.len()),
                "{max_bytes}: {fitted}"
            );
        }
    }

    #[test]
    fn message_keeps_lines_that_fit() {
        let lines = vec!["one".to_owned(), "two".to_owned()];
        assert_eq!(
            message(lines, Some("page 1/2".into())),
            "one\ntwo\npage 1/2"
        );
        assert_eq!(message(Vec::<String>::new(), None), "");
    }

    #[test]
    fn message_cuts_lines_from_the_end_and_keeps_the_tail() {
        let lines = (0..100).map(|n| format!("{n:02}. {}", "x".repeat(40)));
        let text = message(lines, Some("page 1/9".into()));
        assert!(text.len() <= MAX_MESSAGE_LEN, "{}", text.len());
        assert!(text.starts_with("00. "));
        assert!(text.ends_with("\n…\npage 1/9"), "{text}");
    }

    #[test]
    fn text_without_brackets_is_borrowed() {
        for text in ["Daft Punk - Get Lucky", "", "AC\\DC **bold** :/", "zolc"] {
            assert!(matches!(escape(text), Cow::Borrowed(_)), "{text}");
            assert_eq!(escape(text), text);
        }
    }

    #[test]
    fn brackets_get_a_backslash() {
        let cases = [
            ("[b]x[/b]", r"\[b\]x\[/b\]"),
            (
                "[url=https://evil.example]Lyrics[/url]",
                r"\[url=https://evil.example\]Lyrics\[/url\]",
            ),
            (
                "[link](https://evil.example)",
                r"\[link\](https://evil.example)",
            ),
            ("Song [Official Video]", r"Song \[Official Video\]"),
            ("unclosed [b", r"unclosed \[b"),
            ("]", r"\]"),
        ];
        for (text, expected) in cases {
            assert_eq!(escape(text), expected, "{text}");
        }
    }

    #[test]
    fn backslash_before_a_bracket_cannot_cancel_the_escape() {
        assert_eq!(escape(r"x\[b]"), "x\\\u{200B}\\[b\\]");
        assert_eq!(escape(r"\\[b]"), "\\\\\u{200B}\\[b\\]");
    }

    #[test]
    fn other_backslashes_stay() {
        assert_eq!(escape(r"C:\music\[x]"), "C:\\music\\\u{200B}\\[x\\]");
        assert_eq!(escape(r"a\b [c]"), r"a\b \[c\]");
    }

    #[test]
    fn multi_byte_text_is_kept() {
        assert_eq!(escape("Kult [żółć] 🎵"), r"Kult \[żółć\] 🎵");
    }

    #[test]
    fn every_bracket_is_escaped_and_nothing_else_changes() {
        let text = "a[b]c[[d]]e\\f";
        let escaped = escape(text);
        let unescaped = escaped
            .replace(ZERO_WIDTH_SPACE, "")
            .replace("\\[", "[")
            .replace("\\]", "]");
        assert_eq!(unescaped, text);
        assert_eq!(escaped.matches("\\[").count(), text.matches('[').count());
        assert_eq!(escaped.matches("\\]").count(), text.matches(']').count());
    }

    #[test]
    fn link_is_bbcode() {
        assert_eq!(
            link("https://www.youtube.com/watch?v=5NV6Rdv1a3I", "YouTube"),
            "[url=https://www.youtube.com/watch?v=5NV6Rdv1a3I]YouTube[/url]"
        );
    }

    #[test]
    fn link_text_is_escaped() {
        assert_eq!(
            link("https://example.com", "[b]x"),
            "[url=https://example.com]\\[b\\]x[/url]"
        );
    }

    #[test]
    fn a_url_that_could_end_the_tag_gives_the_text_alone() {
        for url in [
            "https://example.com/]x",
            "https://example.com/[b]",
            "https://example.com/ x",
            "https://example.com/\nx",
        ] {
            assert_eq!(link(url, "[b]x"), "\\[b\\]x", "{url}");
        }
    }
}
