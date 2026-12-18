//! The one marker style for every generated block in a pull request
//! description or an adopted file: [`CommentStyle::Html`] writes
//! `<!-- osf:NAME:start ... -->` ... `<!-- osf:NAME:end -->` and
//! [`CommentStyle::Hash`] writes `# osf:NAME:start ...` ... `# osf:NAME:end`.
//! A start marker may carry `key=value` attributes, such as `head=<sha>`,
//! `version=<n>` or `ref=<sha>`. A reader also accepts a start marker
//! without attributes, which the pr-lens and outline writers used before,
//! and the old status block markers, so an open pull request moves to the
//! new style on its next refresh.
//!
//! Matching is by plain text, never a regular expression, so a name that
//! holds a regex metacharacter needs no escaping.

use std::ops::Range;

/// The comment syntax that fences a marker pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentStyle {
    /// `<!-- osf:NAME:start ... -->` ... `<!-- osf:NAME:end -->`
    Html,
    /// `# osf:NAME:start ...` ... `# osf:NAME:end`
    Hash,
}

impl CommentStyle {
    const fn opening(self) -> &'static str {
        match self {
            Self::Html => "<!--",
            Self::Hash => "# ",
        }
    }
}

/// The start marker for `name`, recording the commit the block was built for.
#[must_use]
pub fn start(style: CommentStyle, name: &str, head: &str) -> String {
    match style {
        CommentStyle::Html => format!("<!-- osf:{name}:start head={head} -->"),
        CommentStyle::Hash => format!("# osf:{name}:start head={head}"),
    }
}

/// The end marker for `name`.
#[must_use]
pub fn end(style: CommentStyle, name: &str) -> String {
    match style {
        CommentStyle::Html => format!("<!-- osf:{name}:end -->"),
        CommentStyle::Hash => format!("# osf:{name}:end"),
    }
}

/// The marker pair the status block used before the shared style.
fn legacy(style: CommentStyle, name: &str) -> Option<(&'static str, &'static str)> {
    (style == CommentStyle::Html && name == "status").then_some((
        "<!-- factory:status:begin -->",
        "<!-- factory:status:end -->",
    ))
}

/// Whether every space-separated token is a non-empty `key=value` attribute.
fn attributes_are_valid(attributes: &str) -> bool {
    !attributes.is_empty()
        && attributes.split(' ').all(|token| {
            token
                .split_once('=')
                .is_some_and(|(key, value)| !key.is_empty() && !value.is_empty())
        })
}

fn html_start_len(prefix: &str, rest: &str) -> Option<usize> {
    if rest.starts_with(" -->") {
        return Some(prefix.len() + " -->".len());
    }
    let attributes_and_close = rest.strip_prefix(' ')?;
    let close = attributes_and_close.find(" -->")?;
    let attributes = attributes_and_close.get(..close)?;
    if !attributes_are_valid(attributes) {
        return None;
    }
    Some(prefix.len() + " ".len() + close + " -->".len())
}

fn hash_start_len(prefix: &str, rest: &str) -> Option<usize> {
    if rest.is_empty() {
        return Some(prefix.len());
    }
    let attributes = rest.strip_prefix(' ')?;
    let line = attributes.split('\n').next()?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if !attributes_are_valid(line) {
        return None;
    }
    Some(prefix.len() + " ".len() + line.len())
}

/// How many bytes of `text` form a start marker for `name`, when `text`
/// begins with one: the current style with or without attributes, or the
/// old HTML status block.
#[must_use]
pub fn start_len(style: CommentStyle, text: &str, name: &str) -> Option<usize> {
    if let Some((old, _)) = legacy(style, name) {
        if text.starts_with(old) {
            return Some(old.len());
        }
    }
    let prefix = match style {
        CommentStyle::Html => format!("<!-- osf:{name}:start"),
        CommentStyle::Hash => format!("# osf:{name}:start"),
    };
    let rest = text.strip_prefix(prefix.as_str())?;
    match style {
        CommentStyle::Html => html_start_len(&prefix, rest),
        CommentStyle::Hash => hash_start_len(&prefix, rest),
    }
}

/// How many bytes of `text` form an end marker for `name`, when `text`
/// begins with one: the current style or the old HTML status block.
#[must_use]
pub fn end_len(style: CommentStyle, text: &str, name: &str) -> Option<usize> {
    if let Some((_, old)) = legacy(style, name) {
        if text.starts_with(old) {
            return Some(old.len());
        }
    }
    let marker = end(style, name);
    text.starts_with(marker.as_str()).then_some(marker.len())
}

/// Whether `line` is exactly a start marker for `name`, with nothing else.
#[must_use]
pub fn is_start_line(style: CommentStyle, line: &str, name: &str) -> bool {
    start_len(style, line, name) == Some(line.len())
}

/// Whether `line` is exactly an end marker for `name`, with nothing else.
#[must_use]
pub fn is_end_line(style: CommentStyle, line: &str, name: &str) -> bool {
    end_len(style, line, name) == Some(line.len())
}

/// Every start marker for `name` in `text`, as `(byte position, byte length)`.
#[must_use]
pub fn find_starts(style: CommentStyle, text: &str, name: &str) -> Vec<(usize, usize)> {
    find_with(style, text, |rest| start_len(style, rest, name))
}

/// Every end marker for `name` in `text`, as `(byte position, byte length)`.
#[must_use]
pub fn find_ends(style: CommentStyle, text: &str, name: &str) -> Vec<(usize, usize)> {
    find_with(style, text, |rest| end_len(style, rest, name))
}

fn find_with(
    style: CommentStyle,
    text: &str,
    len_at: impl Fn(&str) -> Option<usize>,
) -> Vec<(usize, usize)> {
    text.match_indices(style.opening())
        .filter_map(|(at, _)| {
            let rest = text.get(at..)?;
            len_at(rest).map(|len| (at, len))
        })
        .collect()
}

/// Why a marked block could not be found or replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockError {
    /// The text has neither a start nor an end marker for the name.
    Missing,
    /// The markers are unpaired, repeated or out of order.
    Malformed(String),
}

/// The byte range of the single marked block for `name`, from the start of
/// the start-marker line through the end of the end-marker line, including
/// that line's newline when it has one.
///
/// Marker lines are compared after trimming leading and trailing whitespace,
/// so an indented marker and a marker with trailing spaces still count.
///
/// # Errors
/// Returns [`BlockError::Missing`] when both markers are absent, and
/// [`BlockError::Malformed`] when one is missing, either is repeated, or the
/// end marker comes before the start marker.
pub fn block_range(
    style: CommentStyle,
    text: &str,
    name: &str,
) -> Result<Range<usize>, BlockError> {
    let mut starts = 0_usize;
    let mut ends = 0_usize;
    let mut start = None;
    let mut end = None;
    let mut offset = 0_usize;
    for line in text.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']).trim();
        if is_start_line(style, stripped, name) {
            starts += 1;
            if starts == 1 {
                start = Some(offset);
            }
        }
        if is_end_line(style, stripped, name) {
            ends += 1;
            if let Some(start_at) = start {
                if offset >= start_at {
                    end = Some(offset + line.len());
                }
            }
        }
        offset += line.len();
    }
    match (starts, ends) {
        (0, 0) => Err(BlockError::Missing),
        (0, _) => Err(BlockError::Malformed(
            "an end marker has no start marker".to_string(),
        )),
        (_, 0) => Err(BlockError::Malformed(
            "a start marker has no end marker".to_string(),
        )),
        (1, 1) => match (start, end) {
            (Some(start_at), Some(end_at)) if end_at > start_at => Ok(Range {
                start: start_at,
                end: end_at,
            }),
            _ => Err(BlockError::Malformed(
                "the marker pair is out of order".to_string(),
            )),
        },
        (more_starts, _) if more_starts > 1 => Err(BlockError::Malformed(
            "more than one start marker".to_string(),
        )),
        (_, more_ends) => Err(BlockError::Malformed(format!(
            "more than one end marker ({more_ends})"
        ))),
    }
}

/// Replaces the single marked block for `name` in `text` with `block`,
/// leaving every byte outside the marker pair unchanged.
///
/// # Errors
/// Returns the marker errors [`block_range`] returns.
pub fn replace_block(
    style: CommentStyle,
    text: &str,
    name: &str,
    block: &str,
) -> Result<String, BlockError> {
    let range = block_range(style, text, name)?;
    let before = text
        .get(..range.start)
        .ok_or_else(|| BlockError::Malformed("the start offset is not text".to_string()))?;
    let after = text
        .get(range.end..)
        .ok_or_else(|| BlockError::Malformed("the end offset is not text".to_string()))?;
    let mut next = String::with_capacity(text.len());
    next.push_str(before);
    next.push_str(block);
    next.push_str(after);
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_start_marker_carries_the_head() {
        assert_eq!(
            start(CommentStyle::Html, "status", "abc123"),
            "<!-- osf:status:start head=abc123 -->"
        );
        assert!(is_start_line(
            CommentStyle::Html,
            &start(CommentStyle::Html, "status", "abc123"),
            "status"
        ));
    }

    #[test]
    fn the_hash_style_writes_hash_comment_markers() {
        assert_eq!(
            start(CommentStyle::Hash, "hooks", "abc123"),
            "# osf:hooks:start head=abc123"
        );
        assert_eq!(end(CommentStyle::Hash, "hooks"), "# osf:hooks:end");
        assert!(is_start_line(
            CommentStyle::Hash,
            &start(CommentStyle::Hash, "hooks", "abc123"),
            "hooks"
        ));
        assert!(is_end_line(
            CommentStyle::Hash,
            &end(CommentStyle::Hash, "hooks"),
            "hooks"
        ));
        assert!(!is_end_line(
            CommentStyle::Hash,
            "<!-- osf:hooks:end -->",
            "hooks"
        ));
    }

    #[test]
    fn a_start_marker_without_a_head_still_matches() {
        assert!(is_start_line(
            CommentStyle::Html,
            "<!-- osf:pr-lens:start -->",
            "pr-lens"
        ));
        assert!(is_start_line(
            CommentStyle::Hash,
            "# osf:hooks:start",
            "hooks"
        ));
    }

    #[test]
    fn start_markers_carry_any_well_formed_attribute_set() {
        assert!(is_start_line(
            CommentStyle::Html,
            "<!-- osf:hooks:start version=1 ref=abc123 -->",
            "hooks"
        ));
        assert!(is_start_line(
            CommentStyle::Hash,
            "# osf:hooks:start version=1 ref=abc123",
            "hooks"
        ));
        assert!(!is_start_line(
            CommentStyle::Html,
            "<!-- osf:hooks:start version= -->",
            "hooks"
        ));
        assert!(!is_start_line(
            CommentStyle::Hash,
            "# osf:hooks:start version=1 junk",
            "hooks"
        ));
    }

    #[test]
    fn the_old_status_markers_match_for_status_only() {
        assert!(is_start_line(
            CommentStyle::Html,
            "<!-- factory:status:begin -->",
            "status"
        ));
        assert!(is_end_line(
            CommentStyle::Html,
            "<!-- factory:status:end -->",
            "status"
        ));
        assert!(!is_start_line(
            CommentStyle::Html,
            "<!-- factory:status:begin -->",
            "outline"
        ));
        assert!(!is_start_line(
            CommentStyle::Hash,
            "<!-- factory:status:begin -->",
            "status"
        ));
    }

    #[test]
    fn a_marker_with_trailing_text_is_not_a_marker_line() {
        assert!(!is_start_line(
            CommentStyle::Html,
            "<!-- osf:status:start head=a --> x",
            "status"
        ));
        assert!(!is_start_line(
            CommentStyle::Html,
            "<!-- osf:status:start head= -->",
            "status"
        ));
        assert!(!is_start_line(
            CommentStyle::Html,
            "<!-- osf:status:start head=a b -->",
            "status"
        ));
    }

    #[test]
    fn find_starts_reports_positions_and_lengths() {
        let text = "x <!-- osf:a:start head=1 --> y <!-- osf:a:start --> z";
        let found = find_starts(CommentStyle::Html, text, "a");
        assert_eq!(found.len(), 2);
        assert_eq!(
            found.first(),
            Some(&(2, "<!-- osf:a:start head=1 -->".len()))
        );
    }

    #[test]
    fn a_hash_comment_block_is_found_and_replaced() {
        let text =
            "before\n# osf:hooks:start version=1 ref=old\nold body\n# osf:hooks:end\nafter\n";
        let range = block_range(CommentStyle::Hash, text, "hooks").expect("finds the pair");
        assert_eq!(
            text.get(range),
            Some("# osf:hooks:start version=1 ref=old\nold body\n# osf:hooks:end\n")
        );
        let next = "# osf:hooks:start version=1 ref=new\nnew body\n# osf:hooks:end\n";
        let replaced =
            replace_block(CommentStyle::Hash, text, "hooks", next).expect("replaces the block");
        assert_eq!(
            replaced,
            "before\n# osf:hooks:start version=1 ref=new\nnew body\n# osf:hooks:end\nafter\n"
        );
    }

    #[test]
    fn an_html_comment_block_is_found_with_attributes() {
        let text = "before\n  <!-- osf:hooks:start version=1 ref=old -->  \nbody\n<!-- osf:hooks:end -->\nafter\n";
        let range = block_range(CommentStyle::Html, text, "hooks").expect("finds the pair");
        assert_eq!(
            text.get(range),
            Some("  <!-- osf:hooks:start version=1 ref=old -->  \nbody\n<!-- osf:hooks:end -->\n")
        );
    }

    #[test]
    fn malformed_marker_pairs_are_reported() {
        let cases = [
            (
                CommentStyle::Hash,
                "# osf:hooks:start\n",
                "a start marker has no end marker",
            ),
            (
                CommentStyle::Hash,
                "# osf:hooks:end\n",
                "an end marker has no start marker",
            ),
            (
                CommentStyle::Hash,
                "# osf:hooks:end\n# osf:hooks:start\n",
                "the marker pair is out of order",
            ),
            (
                CommentStyle::Hash,
                "# osf:hooks:start\n# osf:hooks:start\n# osf:hooks:end\n",
                "more than one start marker",
            ),
            (
                CommentStyle::Hash,
                "# osf:hooks:start\n# osf:hooks:end\n# osf:hooks:end\n",
                "more than one end marker (2)",
            ),
            (
                CommentStyle::Html,
                "<!-- osf:hooks:start -->\n",
                "a start marker has no end marker",
            ),
            (
                CommentStyle::Html,
                "<!-- osf:hooks:end -->\n",
                "an end marker has no start marker",
            ),
            (
                CommentStyle::Html,
                "<!-- osf:hooks:end -->\n<!-- osf:hooks:start -->\n",
                "the marker pair is out of order",
            ),
        ];
        for (style, text, detail) in cases {
            assert_eq!(
                block_range(style, text, "hooks"),
                Err(BlockError::Malformed(detail.to_string())),
                "{text}"
            );
        }
    }

    #[test]
    fn a_start_marker_lookalike_is_not_a_marker() {
        assert!(block_range(
            CommentStyle::Hash,
            "# osf:hooks:starter\n# osf:hooks:end\n",
            "hooks"
        )
        .is_err());
        assert!(block_range(
            CommentStyle::Html,
            "<!-- osf:hooks:starting -->\n<!-- osf:hooks:end -->\n",
            "hooks"
        )
        .is_err());
    }
}
