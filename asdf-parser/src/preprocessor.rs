//! Preprocessor: extracts `@`-syntax inline code blocks before the PEG parser runs.
//!
//! Every occurrence of `@ <start_flag> ... <end_flag>` in the source is replaced with
//! `@ __inline_<n>`, where `__inline_<n>` is a regular ASDF identifier. The extracted
//! blocks are returned alongside the modified source so later stages can look them up by
//! index.
//!
//! # Delimiter mechanism
//!
//! A *start flag* is the maximal non-whitespace token immediately following `@`.  It is
//! split into two (possibly empty) parts for end-flag computation:
//!
//! - `id_part`   – leading `[a-zA-Z0-9_]` characters (may be empty)
//! - `symbol_seq` – trailing characters that are **not** alphanumeric, `_`, or whitespace
//!   (may also be empty)
//!
//! The matching *end flag* is computed by:
//! 1. Reversing `symbol_seq`
//! 2. Mirroring bracket characters in the reversed sequence: `(↔)`, `[↔]`, `{↔}`, `<↔>`
//! 3. Appending `id_part`
//!
//! When `symbol_seq` is empty the end flag equals the start flag (heredoc-style).
//!
//! Examples:
//! - `{:`       → end `:}`          (empty id, symbols `{:`)
//! - `name>{:+` → end `+:}<name`    (id `name`, symbols `>{:+`)
//! - `EOF`      → end `EOF`         (pure identifier, empty symbols)
//! - `---`      → end `---`         (pure symbols, empty id)
//!
//! The `@` is only treated as a block marker when preceded by ASCII whitespace or
//! positioned at the start of the input, so bare `@` inside words (e.g. email addresses
//! in string literals) are passed through unchanged.

use thiserror::Error;

/// An inline code block extracted from the source.
#[derive(Debug, Clone)]
pub struct InlineBlock {
    /// Raw content between the start and end flags (flags not included).
    pub content: String,
    /// The start delimiter used (e.g. `{:`).
    pub start_flag: String,
    /// The computed end delimiter (e.g. `:}`).
    pub end_flag: String,
}

/// Result of preprocessing an ASDF source file.
#[derive(Debug)]
pub struct PreprocessResult {
    /// Source with every `@ <start_flag>...<end_flag>` replaced by `@ __inline_<n>`.
    pub source: String,
    /// Inline blocks in source order; index `n` corresponds to `__inline_<n>`.
    pub inline_blocks: Vec<InlineBlock>,
}

/// Errors that can occur during preprocessing.
#[derive(Debug, Error)]
pub enum PreprocessError {
    #[error("unclosed inline block at byte offset {offset}: expected closing `{end_flag}`")]
    UnclosedBlock { offset: usize, end_flag: String },
}

/// Preprocess ASDF source by extracting all `@`-syntax inline blocks.
///
/// Returns a [`PreprocessResult`] with the rewritten source and the extracted blocks.
pub fn preprocess(src: &str) -> Result<PreprocessResult, PreprocessError> {
    let mut result = String::with_capacity(src.len());
    let mut inline_blocks: Vec<InlineBlock> = Vec::new();
    // `cursor` tracks our position in `src` (byte offset).
    let mut cursor = 0usize;

    while let Some(rel) = src[cursor..].find('@') {
        let at_offset = cursor + rel;

        // Copy everything up to (but not including) the `@`.
        result.push_str(&src[cursor..at_offset]);

        // Everything after the `@`.
        let after_at = &src[at_offset + 1..];

        // In valid ASDF syntax `@` is always preceded by whitespace (or start-of-input).
        // A bare `@` inside a word (e.g. an email address in a string literal) is not a
        // block marker and must be passed through unchanged.
        let preceded_by_ws = at_offset == 0 || src.as_bytes()[at_offset - 1].is_ascii_whitespace();

        // Skip optional horizontal whitespace between `@` and the start flag.
        let ws_bytes = leading_whitespace_bytes(after_at);
        let flag_src = &after_at[ws_bytes..];

        let parsed = if preceded_by_ws {
            parse_start_flag(flag_src)
        } else {
            None
        };

        if let Some((start_flag, flag_byte_len)) = parsed {
            let end_flag = compute_end_flag(&start_flag);

            // Content begins after the start flag.
            let content_src = &flag_src[flag_byte_len..];

            match content_src.find(end_flag.as_str()) {
                Some(end_pos) => {
                    let content = dedent(&content_src[..end_pos]);
                    let n = inline_blocks.len();
                    inline_blocks.push(InlineBlock {
                        content,
                        start_flag,
                        end_flag: end_flag.clone(),
                    });

                    // Emit the placeholder (keeps `@` as a visual marker).
                    result.push_str(&format!("@ __inline_{n}"));

                    // Advance cursor past: `@` + ws + start_flag + content + end_flag
                    cursor = at_offset + 1 + ws_bytes + flag_byte_len + end_pos + end_flag.len();
                }
                None => {
                    return Err(PreprocessError::UnclosedBlock {
                        offset: at_offset,
                        end_flag,
                    });
                }
            }
        } else {
            // Not a block marker — treat `@` as a literal character.
            result.push('@');
            cursor = at_offset + 1;
        }
    }

    // Append any remaining source after the last match.
    result.push_str(&src[cursor..]);

    Ok(PreprocessResult {
        source: result,
        inline_blocks,
    })
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Number of leading ASCII horizontal-whitespace bytes (space or tab).
fn leading_whitespace_bytes(s: &str) -> usize {
    s.bytes().take_while(|&b| b == b' ' || b == b'\t').count()
}

/// Parse a start flag from the beginning of `s`.
/// Parse a start flag from the beginning of `s`.
///
/// The start flag is the maximal run of non-whitespace characters at the start of `s`.
/// Returns `(start_flag, byte_len)` or `None` if `s` is empty or starts with whitespace.
fn parse_start_flag(s: &str) -> Option<(String, usize)> {
    let byte_len = s
        .char_indices()
        .find(|(_, c)| c.is_whitespace())
        .map(|(i, _)| i)
        .unwrap_or(s.len());

    if byte_len == 0 {
        None
    } else {
        Some((s[..byte_len].to_owned(), byte_len))
    }
}

/// Compute the end flag from a start flag.
fn compute_end_flag(start_flag: &str) -> String {
    // Split into id_part and symbol_seq.
    let sym_start = start_flag
        .char_indices()
        .find(|(_, c)| !c.is_alphanumeric() && *c != '_')
        .map(|(i, _)| i)
        .unwrap_or(start_flag.len());

    let id_part = &start_flag[..sym_start];
    let sym_seq = &start_flag[sym_start..];

    // Reverse the symbol sequence and mirror brackets.
    let mirrored: String = sym_seq.chars().rev().map(mirror_bracket).collect();

    format!("{mirrored}{id_part}")
}

/// Remove the maximum common leading whitespace from every line in `s`.
///
/// Only non-empty lines (those containing at least one non-whitespace character)
/// are considered when computing the minimum indentation.  Empty and
/// whitespace-only lines are truncated to the minimum indent length (or left
/// empty if they are shorter).
fn dedent(s: &str) -> String {
    let min_indent = s
        .split('\n')
        .filter(|l| l.chars().any(|c| !c.is_whitespace()))
        .map(|l| l.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
        .min()
        .unwrap_or(0);
    if min_indent == 0 {
        return s.to_owned();
    }
    s.split('\n')
        .map(|l| &l[min_indent.min(l.len())..])
        .collect::<Vec<_>>()
        .join("\n")
}

/// Mirror a bracket character; return the character unchanged for non-brackets.
#[inline]
fn mirror_bracket(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- compute_end_flag ---

    #[test]
    fn end_flag_simple() {
        assert_eq!(compute_end_flag("{:"), ":}");
    }

    #[test]
    fn end_flag_with_id() {
        assert_eq!(compute_end_flag("name>{:+"), "+:}<name");
    }

    #[test]
    fn end_flag_pure_symbols() {
        assert_eq!(compute_end_flag("---"), "---");
    }

    #[test]
    fn end_flag_pure_identifier() {
        // Pure identifier: symbol_seq is empty → end flag equals start flag.
        assert_eq!(compute_end_flag("EOF"), "EOF");
        assert_eq!(compute_end_flag("__inline_0"), "__inline_0");
    }

    // --- preprocess: basic extraction ---

    #[test]
    fn single_block_default_delimiter() {
        let src = r#"code: sh @ {:
    echo hello
:}"#;
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, "code: sh @ __inline_0");
        assert_eq!(res.inline_blocks.len(), 1);
        assert_eq!(res.inline_blocks[0].start_flag, "{:");
        assert_eq!(res.inline_blocks[0].end_flag, ":}");
        assert_eq!(res.inline_blocks[0].content, "\necho hello\n");
    }

    #[test]
    fn single_block_custom_delimiter() {
        let src = "fragment f = python @ name>{:+\n    pass\n+:}<name";
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, "fragment f = python @ __inline_0");
        assert_eq!(res.inline_blocks[0].start_flag, "name>{:+");
        assert_eq!(res.inline_blocks[0].end_flag, "+:}<name");
        assert_eq!(res.inline_blocks[0].content, "\npass\n");
    }

    #[test]
    fn multiple_blocks() {
        let src = "a @ {: foo :} b @ {: bar :}";
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, "a @ __inline_0 b @ __inline_1");
        assert_eq!(res.inline_blocks.len(), 2);
        assert_eq!(res.inline_blocks[0].content, "foo ");
        assert_eq!(res.inline_blocks[1].content, "bar ");
    }

    #[test]
    fn at_without_start_flag_passes_through() {
        let src = "user@example.com";
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, "user@example.com");
        assert!(res.inline_blocks.is_empty());
    }

    #[test]
    fn pure_identifier_flag() {
        // Pure identifier: end flag equals start flag (heredoc-style).
        let src = "x @ EOF\n    body\nEOF y";
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, "x @ __inline_0 y");
        assert_eq!(res.inline_blocks[0].start_flag, "EOF");
        assert_eq!(res.inline_blocks[0].end_flag, "EOF");
        assert_eq!(res.inline_blocks[0].content, "\nbody\n");
    }

    #[test]
    fn block_content_with_special_chars() {
        let src = r#"code: sh @ {:
    curl -sf "http://host/health" | jq '.status'
:}"#;
        let res = preprocess(src).unwrap();
        assert_eq!(
            res.inline_blocks[0].content,
            "\ncurl -sf \"http://host/health\" | jq '.status'\n"
        );
    }

    #[test]
    fn block_content_containing_at_symbol() {
        let src = "code: sh @ {:\n    echo user@host\n:}";
        let res = preprocess(src).unwrap();
        // The @ inside the content is consumed as part of the block.
        assert_eq!(res.inline_blocks[0].content, "\necho user@host\n");
        assert_eq!(res.source, "code: sh @ __inline_0");
    }

    #[test]
    fn unclosed_block_returns_error() {
        let src = "code: sh @ {: unclosed";
        let err = preprocess(src).unwrap_err();
        match err {
            PreprocessError::UnclosedBlock { end_flag, .. } => {
                assert_eq!(end_flag, ":}");
            }
        }
    }

    #[test]
    fn unclosed_block_offset_is_at_position() {
        let src = "prefix @ {: no end";
        let err = preprocess(src).unwrap_err();
        match err {
            PreprocessError::UnclosedBlock { offset, .. } => {
                assert_eq!(&src[offset..offset + 1], "@");
            }
        }
    }

    #[test]
    fn no_at_symbol_is_unchanged() {
        let src = "stream temp: Float\nstatus healthy: Bool = 0";
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, src);
        assert!(res.inline_blocks.is_empty());
    }

    #[test]
    fn spec_value_inline_block() {
        let src = "description: @ {:\n    multiline\n    text\n:}";
        let res = preprocess(src).unwrap();
        assert_eq!(res.source, "description: @ __inline_0");
        assert_eq!(res.inline_blocks[0].content, "\nmultiline\ntext\n");
    }

    // --- proptest ---

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn placeholder_count_matches_block_count(
            contents in proptest::collection::vec("[^\x00]*", 0..5),
        ) {
            // Build source with N blocks using default delimiter.
            let src: String = contents.iter()
                .map(|c| format!("x @ {{: {c} :}} "))
                .collect();
            let res = preprocess(&src).unwrap();
            prop_assert_eq!(res.inline_blocks.len(), contents.len());
            for n in 0..contents.len() {
                let placeholder = format!("__inline_{n}");
                prop_assert!(res.source.contains(&placeholder));
            }
        }
    }
}
