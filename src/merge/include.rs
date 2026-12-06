use std::borrow::Cow;
use std::iter::Peekable;
use std::ops::Range;

use serde::Deserialize;
use toml::de::ValueDeserializer;
use toml_parser::lexer::{Lexer, TokenKind};
use toml_parser::{ParseError, Source, Span};

use super::SourceId;
use crate::Result;
use crate::comments::{tera_tag_end, trim_tera_tag};
use crate::error::Error;
use crate::vars::tera_block_delta;

const ROOT: &str = "include";
const NAMESPACED: &str = "teravars.include";

#[derive(Debug)]
pub(super) struct Includes {
    pub(super) paths: Vec<String>,
    pub(super) value_span: Option<Range<usize>>,
    name: Option<&'static str>,
    ambiguous: Option<(&'static str, Range<usize>)>,
}

impl Includes {
    /// Rewrite just the include value and retain the original physical line
    /// count, including CRLFs. Everything outside that value is untouched.
    pub(super) fn replacement(&self, text: &str, paths: &[String]) -> Option<String> {
        let span = self.value_span.as_ref()?;
        if self.paths.as_slice() == paths {
            return None;
        }
        let value = &text[span.clone()];
        let blanked = super::tolerant::blank_tera_comments(value);
        let mut replacement = String::with_capacity(text.len());
        let mut pos = 0;
        replacement.push_str(&text[..span.start]);
        let strings = Tokens::new(&blanked).filter(|token| {
            matches!(
                token.kind,
                TokenKind::BasicString
                    | TokenKind::LiteralString
                    | TokenKind::MlBasicString
                    | TokenKind::MlLiteralString
            )
        });
        for (token, path) in strings.zip(paths) {
            let start = token.end - token.raw.len();
            replacement.push_str(&value[pos..start]);
            encode_string(&mut replacement, path);
            for line in value[start..token.end].split_inclusive('\n') {
                if line.ends_with("\r\n") {
                    replacement.push_str("\r\n");
                } else if line.ends_with('\n') {
                    replacement.push('\n');
                }
            }
            pos = token.end;
        }
        replacement.push_str(&text[span.start + pos..]);
        Some(replacement)
    }

    pub(super) fn ambiguous_span(&self) -> Option<Range<usize>> {
        self.ambiguous.as_ref().map(|(_, span)| span.clone())
    }

    pub(super) fn invalid_error(&self, source: &SourceId, cause: impl std::fmt::Display) -> Error {
        invalid(source, self.name.unwrap_or(ROOT), cause)
    }

    pub(super) fn check_rendered(&self, parsed: &toml::Table, source: &SourceId) -> Result<()> {
        if self.ambiguous.is_none() {
            return Ok(());
        }
        let namespaced = parsed
            .get("teravars")
            .and_then(toml::Value::as_table)
            .is_some_and(|table| table.contains_key(ROOT));
        for (name, exists) in [(ROOT, parsed.contains_key(ROOT)), (NAMESPACED, namespaced)] {
            if exists && self.name != Some(name) {
                return Err(invalid(
                    source,
                    name,
                    "owning table depends on Tera rendering",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn render_error(&self, source: &SourceId, cause: String) -> Error {
        match &self.ambiguous {
            Some((name, _)) => invalid(
                source,
                name,
                format_args!("owning table depends on Tera rendering; rendering failed: {cause}"),
            ),
            None => Error::Render(format!("{source}: {cause}")),
        }
    }
}

fn encode_string(output: &mut String, value: &str) {
    use std::fmt::Write;

    output.push('"');
    for c in value.chars() {
        match c {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            // Tera must not interpret template delimiters introduced by an
            // already-expanded filename. TOML decodes these escapes later.
            '{' => output.push_str("\\u007B"),
            '\u{0}'..='\u{1f}' | '\u{7f}' => {
                write!(output, "\\u{:04X}", c as u32).unwrap();
            }
            _ => output.push(c),
        }
    }
    output.push('"');
}

#[derive(Debug)]
pub(super) enum IncludeScanError {
    Invalid(Error, Range<usize>),
    Conflict(Error, Range<usize>),
}

impl From<IncludeScanError> for Error {
    fn from(error: IncludeScanError) -> Self {
        match error {
            IncludeScanError::Invalid(error, _) | IncludeScanError::Conflict(error, _) => error,
        }
    }
}

// Locate static assignments in the source without requiring unrelated
// template values to be valid TOML before rendering.
pub(super) fn extract_include_paths(
    text: &str,
    source: &SourceId,
) -> std::result::Result<Includes, IncludeScanError> {
    use TokenKind::*;

    let mut tokens = Tokens::new(text).peekable();
    let mut section = Section::Root;
    let mut root = None;
    let mut namespaced = None;
    let mut ambiguous = None;

    while let Some(first) = tokens.next() {
        let owner = match first.kind {
            Newline => continue,
            LeftSquareBracket => {
                // A potentially active header may change the active table.
                // A guaranteed static header restores definite ownership.
                let mut end = first.end;
                let mut closing_end = None;
                section = if !first.definite {
                    Section::Ambiguous
                } else if tokens
                    .next_if(|t| t.block_depth == first.block_depth && t.is_key("teravars"))
                    .is_some()
                    && let Some(close) = tokens.next_if(|t| {
                        t.block_depth == first.block_depth && t.kind == RightSquareBracket
                    })
                {
                    closing_end = Some(close.end);
                    if tokens.peek().is_none_or(|t| t.kind == Newline) {
                        Section::Teravars
                    } else {
                        Section::Other
                    }
                } else {
                    Section::Other
                };
                while let Some(token) =
                    tokens.next_if(|t| t.kind != Newline && t.block_depth >= first.block_depth)
                {
                    end = token.end;
                    if token.kind == RightSquareBracket {
                        closing_end = Some(end);
                    }
                }
                // Inspect skipped Tera tags inside the header, not statements
                // following its closing bracket.
                let header = &text[first.end..closing_end.unwrap_or(end)];
                if header.contains("{{") || header.contains("{%") || header.contains("{#") {
                    section = Section::Ambiguous;
                }
                continue;
            }
            Atom if first.raw.starts_with("{{") => {
                section = Section::Ambiguous;
                None
            }
            _ if first.block_depth != 0 => None,
            _ if first.is_key(ROOT) => match section {
                Section::Root => Some((&mut root, ROOT)),
                Section::Teravars => Some((&mut namespaced, NAMESPACED)),
                Section::Ambiguous => {
                    if let Some(eq) = take(&mut tokens, Equals) {
                        let end = value_end(&mut tokens, &eq, false);
                        ambiguous = Some((ROOT, first.end - first.raw.len()..end));
                        continue;
                    }
                    None
                }
                Section::Other => None,
            },
            _ if matches!(section, Section::Root | Section::Ambiguous)
                && first.is_key("teravars") =>
            {
                if take(&mut tokens, Dot).is_some() {
                    take_key(&mut tokens, ROOT).then_some((&mut namespaced, NAMESPACED))
                } else {
                    if take(&mut tokens, Equals).is_some()
                        && take(&mut tokens, LeftCurlyBracket).is_some()
                    {
                        if let Some(value) = inline_include(&mut tokens, source)? {
                            if matches!(section, Section::Ambiguous) {
                                ambiguous = Some((NAMESPACED, value));
                            } else {
                                record(&mut namespaced, value, source, NAMESPACED)?;
                            }
                        }
                    }
                    None
                }
            }
            _ => None,
        };

        if let Some((slot, name, eq)) =
            owner.and_then(|(slot, name)| take(&mut tokens, Equals).map(|eq| (slot, name, eq)))
        {
            let start = eq.end;
            let end = value_end(&mut tokens, &eq, false);
            if matches!(section, Section::Ambiguous) {
                ambiguous = Some((name, first.end - first.raw.len()..end));
            } else {
                record(slot, start..end, source, name)?;
            }
        } else {
            value_end(&mut tokens, &first, false);
        }
    }

    let (value, name) = match (root, namespaced) {
        (Some(_), Some(span)) => {
            return Err(IncludeScanError::Conflict(
                Error::IncludeConflict {
                    path: source.to_diagnostic_path(),
                },
                span,
            ));
        }
        (Some(value), None) => (Some(value), Some(ROOT)),
        (None, Some(value)) => (Some(value), Some(NAMESPACED)),
        (None, None) => (None, None),
    };
    let (paths, value_span) = if let (Some(span), Some(name)) = (value, name) {
        let raw = &text[span.clone()];
        let value = raw.trim_matches([' ', '\t', '\r', '\n']);
        let start = span.start + raw.len() - raw.trim_start_matches([' ', '\t', '\r', '\n']).len();
        let blanked = super::tolerant::blank_tera_comments(value);
        let paths = ValueDeserializer::parse(&blanked)
            .and_then(Vec::<String>::deserialize)
            .map_err(|err| {
                IncludeScanError::Invalid(invalid(source, name, err), start..start + value.len())
            })?;
        (paths, Some(start..start + value.len()))
    } else {
        (Vec::new(), None)
    };
    Ok(Includes {
        paths,
        value_span,
        name,
        ambiguous,
    })
}

enum Section {
    Root,
    Teravars,
    Other,
    Ambiguous,
}

fn inline_include(
    tokens: &mut Peekable<Tokens<'_>>,
    source: &SourceId,
) -> std::result::Result<Option<Range<usize>>, IncludeScanError> {
    use TokenKind::*;

    let mut value = None;
    while let Some(first) = tokens.next() {
        if first.block_depth != 0 {
            continue;
        }
        match first.kind {
            RightCurlyBracket => return Ok(value),
            Newline => continue,
            _ => {}
        }
        let eq = if first.is_key(ROOT) {
            take(tokens, Equals)
        } else {
            None
        };
        if let Some(eq) = eq {
            let end = value_end(tokens, &eq, true);
            record(&mut value, eq.end..end, source, NAMESPACED)?;
        } else {
            value_end(tokens, &first, true);
        }
        if take(tokens, Comma).is_none() {
            break;
        }
    }
    match (take(tokens, RightCurlyBracket), value) {
        (None, Some(span)) => Err(IncludeScanError::Invalid(
            invalid(source, NAMESPACED, "unclosed inline table"),
            span,
        )),
        (_, value) => Ok(value),
    }
}

fn record(
    slot: &mut Option<Range<usize>>,
    value: Range<usize>,
    source: &SourceId,
    name: &str,
) -> std::result::Result<(), IncludeScanError> {
    if slot.replace(value.clone()).is_some() {
        Err(IncludeScanError::Invalid(
            invalid(source, name, "duplicate declaration"),
            value,
        ))
    } else {
        Ok(())
    }
}

fn invalid(source: &SourceId, name: &str, err: impl std::fmt::Display) -> Error {
    Error::Extract(format!("{source} `{name}`: {err}"))
}

fn take<'a>(tokens: &mut Peekable<Tokens<'a>>, kind: TokenKind) -> Option<Lexeme<'a>> {
    // A directive's key and separators must be at the same static depth.
    tokens.next_if(|t| t.block_depth == 0 && t.kind == kind)
}

fn take_key(tokens: &mut Peekable<Tokens<'_>>, key: &str) -> bool {
    tokens
        .next_if(|t| t.block_depth == 0 && t.is_key(key))
        .is_some()
}

// Only a newline outside a value ends a document assignment. An inline
// table member ends at its own comma or closing brace instead.
fn value_end(tokens: &mut Peekable<Tokens<'_>>, start: &Lexeme<'_>, inline: bool) -> usize {
    use TokenKind::*;

    let mut end = start.end;
    let mut depth = 0usize;
    let mut nesting_block = start.block_depth;
    while let Some(token) = tokens.peek() {
        if token.block_depth < start.block_depth {
            break;
        }
        if token.block_depth < nesting_block {
            depth = 0;
        }
        if depth == 0
            && if inline {
                token.block_depth == start.block_depth
                    && matches!(token.kind, Comma | RightCurlyBracket)
            } else {
                token.kind == Newline
            }
        {
            break;
        }
        let token = tokens.next().unwrap();
        if depth == 0 {
            nesting_block = token.block_depth;
        }
        if token.block_depth != nesting_block || token.kind == Newline {
            continue;
        }
        match token.kind {
            LeftSquareBracket | LeftCurlyBracket => depth += 1,
            RightSquareBracket | RightCurlyBracket => depth = depth.saturating_sub(1),
            _ => {}
        }
        end = token.end;
    }
    end
}

struct Lexeme<'a> {
    kind: TokenKind,
    raw: &'a str,
    end: usize,
    block_depth: usize,
    definite: bool,
}

impl Lexeme<'_> {
    fn is_key(&self, key: &str) -> bool {
        match self.kind {
            TokenKind::Atom => self.raw == key,
            TokenKind::BasicString | TokenKind::LiteralString => {
                let raw = toml_parser::Raw::new_unchecked(
                    self.raw,
                    self.kind.encoding(),
                    Span::new_unchecked(0, self.raw.len()),
                );
                let mut decoded = Cow::Borrowed("");
                let mut bad = false;
                raw.decode_key(&mut decoded, &mut |_: ParseError| bad = true);
                !bad && decoded == key
            }
            _ => false,
        }
    }
}

struct Tokens<'a> {
    text: &'a str,
    lexer: Lexer<'a>,
    offset: usize,
    block_depth: usize,
    capture_depth: Option<usize>,
    branches: Vec<Branch>,
    raw_resume: Option<usize>,
    output_seen: bool,
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            lexer: Source::new(text).lex(),
            offset: 0,
            block_depth: 0,
            capture_depth: None,
            branches: Vec::new(),
            raw_resume: None,
            output_seen: false,
        }
    }

    fn live(&self) -> bool {
        self.branches.last().is_none_or(|branch| branch.live)
    }

    fn definite_header(&self, start: usize) -> bool {
        if self.block_depth == 0 {
            return true;
        }
        // Earlier output may have opened a multiline TOML string. A
        // guaranteed branch can also concatenate its header with earlier
        // rendered text unless an untrimmed newline separates them.
        !self.output_seen
            && self.block_depth == self.branches.len()
            && self.branches.iter().all(|b| b.certain)
            && self.text[self.offset..start].contains('\n')
            && self.text.as_bytes().get(self.offset.saturating_sub(3)) != Some(&b'-')
    }

    fn branch_tag(&mut self, keyword: &str, args: &str) {
        match keyword {
            "if" => {
                let mut branch = Branch {
                    live: false,
                    fallthrough: self.live(),
                    prior_false: true,
                    certain: false,
                };
                branch.arm(args);
                self.branches.push(branch);
            }
            "elif" | "else" => {
                if let Some(branch) = self.branches.last_mut() {
                    branch.arm(if keyword == "else" { "true" } else { args });
                }
            }
            "endif" => {
                self.branches.pop();
            }
            _ => {}
        }
    }
}

// Unknown expressions may take either arm. Never evaluate them without the
// variables that the include itself might provide.
struct Branch {
    live: bool,
    fallthrough: bool,
    prior_false: bool,
    certain: bool,
}

impl Branch {
    fn arm(&mut self, condition: &str) {
        let condition = condition.trim();
        self.live = self.fallthrough && condition != "false";
        self.fallthrough &= condition != "true";
        self.certain = self.prior_false && condition == "true";
        self.prior_false &= condition == "false";
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Lexeme<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        use TokenKind::*;

        loop {
            let (start, end, kind) = if self.live() {
                let token = self.lexer.next()?;
                (
                    self.offset + token.span().start(),
                    self.offset + token.span().end(),
                    token.kind(),
                )
            } else {
                // Dead text need not be valid TOML. Find Tera tags without
                // letting a TOML string consume the matching branch tag.
                let start = self.offset
                    + self.text.as_bytes()[self.offset..]
                        .windows(2)
                        .position(|pair| matches!(pair, b"{%" | b"{{" | b"{#"))?;
                (start, start + 1, LeftCurlyBracket)
            };
            if kind == LeftCurlyBracket && self.raw_resume.is_none() {
                let rest = &self.text[start..];
                let delim: &[u8] = match rest.as_bytes().get(1) {
                    Some(b'{') => b"}}",
                    Some(b'%') => b"%}",
                    Some(b'#') => b"#}",
                    _ => b"",
                };
                if !delim.is_empty() {
                    // Restart after the entire tag: TOML tokens inside a
                    // Tera expression have no bearing on TOML nesting.
                    let body = &rest[2..];
                    let tag_end = tera_tag_end(body, delim);
                    self.offset = start + 2 + tag_end.unwrap_or(body.len());
                    if let Some(end) = tag_end.filter(|_| delim == b"%}") {
                        let tag = trim_tera_tag(&body[..end - 2]);
                        let (keyword, args) =
                            tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
                        self.branch_tag(keyword, args);
                        if keyword == "raw" {
                            let (body_end, resume) = raw_block_end(self.text, self.offset);
                            if self.live() && self.capture_depth.is_none() {
                                self.lexer = Source::new(&self.text[self.offset..body_end]).lex();
                                self.raw_resume = Some(resume);
                                self.block_depth += 1;
                                continue;
                            }
                            self.offset = resume;
                        } else {
                            match block_delta(keyword, args) {
                                1 => {
                                    self.block_depth += 1;
                                    if matches!(
                                        keyword,
                                        "set" | "set_global" | "macro" | "component"
                                    ) && self.capture_depth.is_none()
                                    {
                                        self.capture_depth = Some(self.block_depth);
                                    }
                                }
                                -1 => {
                                    self.block_depth = self.block_depth.saturating_sub(1);
                                    if self
                                        .capture_depth
                                        .is_some_and(|depth| self.block_depth < depth)
                                    {
                                        self.capture_depth = None;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    self.lexer = Source::new(&self.text[self.offset..]).lex();
                    if delim == b"}}" && self.capture_depth.is_none() && self.live() {
                        self.output_seen = true;
                        return Some(Lexeme {
                            kind: Atom,
                            raw: &self.text[start..self.offset],
                            end: self.offset,
                            block_depth: self.block_depth,
                            definite: false,
                        });
                    }
                    continue;
                }
            }
            if kind == Eof {
                if let Some(resume) = self.raw_resume.take() {
                    self.offset = resume;
                    self.lexer = Source::new(&self.text[resume..]).lex();
                    self.block_depth -= 1;
                    continue;
                }
                return None;
            }
            if self.capture_depth.is_none() && self.live() && !matches!(kind, Whitespace | Comment)
            {
                return Some(Lexeme {
                    kind,
                    raw: &self.text[start..end],
                    end,
                    block_depth: self.block_depth,
                    definite: kind == LeftSquareBracket && self.definite_header(start),
                });
            }
        }
    }
}

fn block_delta(keyword: &str, args: &str) -> i8 {
    match keyword {
        "component" => 1,
        "endcomponent" | "endset" => -1,
        "set" | "set_global" => {
            let args = args.trim_start();
            let name_end = args
                .find(|c: char| c.is_whitespace() || matches!(c, '=' | '|'))
                .unwrap_or(args.len());
            i8::from(!args[name_end..].trim_start().starts_with('='))
        }
        _ => tera_block_delta(keyword),
    }
}

pub(super) fn raw_block_end(text: &str, mut offset: usize) -> (usize, usize) {
    while let Some(open) = text[offset..].find("{%") {
        let start = offset + open;
        offset = start + 2;
        let tag = text[offset..].trim_start_matches(|c: char| c.is_whitespace() || c == '-');
        if let Some(close) = tag.strip_prefix("endraw") {
            let close = close.trim_start_matches(|c: char| c.is_whitespace() || c == '-');
            if close.starts_with("%}") {
                return (start, text.len() - close.len() + 2);
            }
        }
    }
    (text.len(), text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacements_preserve_assignment_surroundings() {
        let source = SourceId::Name("example".to_owned());
        let paths = vec!["C:\\new\\\"name\".toml\n".to_owned()];
        for (prefix, suffix) in [
            ("include = \t", " # keep\r\nx = 1\r\n"),
            ("'teravars'.\"include\" = ", " # keep\r\nx = 1\r\n"),
            ("[teravars]\r\ninclude = ", " # keep\r\nx = 1\r\n"),
            ("teravars = { include = ", ", other = 1 } # keep\r\n"),
        ] {
            let value = "[\r\n  'old.toml',\r\n]";
            let input = format!("{prefix}{value}{suffix}");
            let includes = extract_include_paths(&input, &source).unwrap();
            assert_eq!(
                includes.value_span,
                Some(prefix.len()..prefix.len() + value.len())
            );
            assert!(includes.replacement(&input, &includes.paths).is_none());
            let replaced = includes.replacement(&input, &paths).unwrap();
            assert!(replaced.starts_with(prefix));
            assert!(replaced.ends_with(suffix));
            assert_eq!(
                replaced.matches("\r\n").count(),
                input.matches("\r\n").count()
            );
            assert_eq!(
                extract_include_paths(&replaced, &source).unwrap().paths,
                paths
            );
            replaced.parse::<toml::Table>().unwrap();
        }
    }

    #[test]
    fn scanner_distinguishes_invalid_include_from_conflict() {
        let source = SourceId::Name("example".to_owned());
        assert!(matches!(
            extract_include_paths("include = 'old.toml'", &source),
            Err(IncludeScanError::Invalid(Error::Extract(_), _))
        ));
        assert!(matches!(
            extract_include_paths("include = []\nteravars.include = []", &source),
            Err(IncludeScanError::Conflict(Error::IncludeConflict { .. }, _))
        ));
    }
}
