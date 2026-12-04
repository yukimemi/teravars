//! Opaque stand-ins for TOML comments while a source is rendered.
//!
//! Each comment is replaced by a short comment of its own (`#` plus a nonce
//! and an index), which Tera passes through and TOML ignores. The scanners of
//! the loader therefore keep working on comment-shaped text, template syntax in
//! a comment is never evaluated, and after rendering every marker that is
//! actually emitted is swapped back for the original comment text.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;

use crate::comments::comment_ranges;
use crate::{Error, Result};

const END: char = '\u{e001}';

pub(super) struct CommentMarks {
    prefix: String,
    comments: Vec<String>,
    /// `(start in marked text, marked length, original length)`.
    entries: Vec<(usize, usize, usize)>,
}

impl CommentMarks {
    /// Marked text of `original`, or `None` when it has no comments.
    pub(super) fn mark(original: &str) -> Result<Option<(String, Self)>> {
        let ranges = comment_ranges(original);
        if ranges.is_empty() {
            return Ok(None);
        }
        let nonce = RandomState::new().build_hasher().finish();
        let prefix = format!("\u{e003}{nonce:016x}_");
        if original.contains(&prefix) {
            return Err(Error::Render("comment marker collision".into()));
        }
        let mut marked = String::with_capacity(original.len());
        let mut marks = Self {
            prefix,
            comments: Vec::with_capacity(ranges.len()),
            entries: Vec::with_capacity(ranges.len()),
        };
        let mut last = 0;
        for range in ranges {
            marked.push_str(&original[last..range.start]);
            let marker = format!("#{}{}{END}", marks.prefix, marks.comments.len());
            marks
                .entries
                .push((marked.len(), marker.len(), range.len()));
            marked.push_str(&marker);
            marks.comments.push(original[range.clone()].to_owned());
            last = range.end;
        }
        marked.push_str(&original[last..]);
        Ok(Some((marked, marks)))
    }

    /// Offset in the original text of an offset in the marked text.
    fn original_offset(&self, offset: usize) -> usize {
        let mut delta = 0isize;
        for &(start, marked, original) in &self.entries {
            if offset < start {
                break;
            }
            if offset < start + marked {
                return (start as isize + delta) as usize;
            }
            delta += original as isize - marked as isize;
        }
        (offset as isize + delta) as usize
    }

    pub(super) fn original_span(&self, span: Range<usize>) -> Range<usize> {
        self.original_offset(span.start)..self.original_offset(span.end)
    }

    /// Swap every emitted marker back for its comment.
    pub(super) fn restore(&self, text: &str) -> Result<String> {
        let pattern = format!("#{}", self.prefix);
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find(&pattern) {
            out.push_str(&rest[..i]);
            let tail = &rest[i + pattern.len()..];
            let (index, tail) = tail
                .split_once(END)
                .ok_or_else(|| Error::Render("corrupted comment marker".into()))?;
            let comment = index
                .parse::<usize>()
                .ok()
                .and_then(|i| self.comments.get(i))
                .ok_or_else(|| Error::Render("unknown comment marker".into()))?;
            out.push_str(comment);
            rest = tail;
        }
        out.push_str(rest);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_restore_and_map_offsets() {
        let original = "a = 1 # note {{ x }}\n# whole\nb = \"#kept\"\n";
        let (marked, marks) = CommentMarks::mark(original).unwrap().unwrap();
        assert!(!marked.contains("note"));
        assert!(marked.contains("\"#kept\""));
        assert_eq!(marks.restore(&marked).unwrap(), original);
        let b = marked.find("b = ").unwrap();
        assert_eq!(&original[marks.original_offset(b)..][..3], "b =");
        assert!(CommentMarks::mark("a = 1\n").unwrap().is_none());
    }
}
