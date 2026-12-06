//! Assignment-level `[vars]` extraction for documents that are not valid TOML
//! until Tera has rendered them.
//!
//! [`crate::extract_vars`] parses the whole `[vars]` section at once, so one
//! malformed line, a declaration inside a Tera block or an unquoted template
//! value (`port = {{ vars.base }}`) loses every var. This extractor reads the
//! document one assignment at a time instead:
//!
//! - A projection of Tera control tags and statement indices selects active
//!   declarations without evaluating their values prematurely.
//! - A value containing template syntax outside a TOML string is kept as its
//!   template text, rendered by the normal vars resolution, and re-typed from
//!   the rendered text ([`typed_value`]).
//! - Each statement that is not valid TOML is skipped and reported with its
//!   byte span, so valid siblings and inherited vars are retained.

use std::ops::Range;

use toml::{Table, Value};

use crate::comments::{comment_ranges, tera_tag_end};

pub(super) struct Extracted {
    pub(super) vars: Table,
    /// Paths (below `vars`) whose candidate is an unrendered template.
    pub(super) typed: Vec<TypedPath>,
    /// Malformed statements. Spans index the text given to [`extract`].
    pub(super) errors: Vec<(toml::de::Error, Range<usize>)>,
}

pub(super) type TypedPath = Vec<(String, Option<usize>)>;

enum Target {
    Root,
    Vars(Vec<String>),
    Skip,
}

impl Extracted {
    pub(super) fn shift_paths(&mut self, inherited: &Table, options: &super::LoadOptions) {
        if options.policy("vars") != super::MergePolicy::DeepRecursive {
            return;
        }
        for path in &mut self.typed {
            let mut current = inherited;
            for (key, index) in path {
                match (current.get(key), index) {
                    (Some(Value::Table(table)), None) => current = table,
                    (Some(Value::Array(items)), Some(index)) => {
                        *index += items.len();
                        break;
                    }
                    _ => break,
                }
            }
        }
    }
}

pub(super) fn extract(text: &str) -> Extracted {
    let (blank, statements, _, _) = project(text);
    collect(&blank, &statements)
}

enum Statement {
    Header(Range<usize>),
    Assignment(Range<usize>),
}

fn project(text: &str) -> (String, Vec<Statement>, String, Vec<usize>) {
    let mut blank = text.as_bytes().to_vec();
    for range in comment_ranges(text) {
        blank[range].fill(b' ');
    }
    let blank = String::from_utf8(blank).expect("comments are blanked as whole characters");
    let mut statements = Vec::new();
    let mut projection = String::new();
    let mut unconditional = Vec::new();
    let mut depth = 0usize;
    let mut header_certain = true;
    let b = blank.as_bytes();
    use std::fmt::Write as _;
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i] == b'{' && matches!(b.get(i + 1), Some(b'%' | b'#' | b'{')) {
            let Some(end) = tag_end(&blank, i) else {
                break;
            };
            if b[i + 1] == b'%' {
                projection.push_str(&blank[i..end]);
                let body = crate::comments::trim_tera_tag(&blank[i + 2..end - 2]);
                match crate::vars::tera_block_delta(body.split_whitespace().next().unwrap_or("")) {
                    1 => depth += 1,
                    -1 => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            i = end;
        } else if b[i] == b'[' {
            let end = blank[i..].find('\n').map_or(b.len(), |n| i + n);
            let _ = write!(projection, "{};", statements.len());
            header_certain = depth == 0;
            if header_certain {
                unconditional.push(statements.len());
            }
            statements.push(Statement::Header(i..end));
            i = end;
        } else {
            let end = statement_end(&blank, i);
            let _ = write!(projection, "{};", statements.len());
            if depth == 0 && header_certain {
                unconditional.push(statements.len());
            }
            statements.push(Statement::Assignment(i..end));
            i = end;
        }
    }
    (blank, statements, projection, unconditional)
}

fn collect<'a>(blank: &str, statements: impl IntoIterator<Item = &'a Statement>) -> Extracted {
    let mut out = Extracted {
        vars: Table::new(),
        typed: Vec::new(),
        errors: Vec::new(),
    };
    let mut target = Target::Root;
    for statement in statements {
        match statement {
            Statement::Header(span) => header(blank, span.clone(), &mut target, &mut out),
            Statement::Assignment(span) => assignment(blank, span.clone(), &target, &mut out),
        }
    }
    out
}

pub(super) fn extract_selected(
    text: &str,
    engine: &mut crate::Engine,
    extra: &tera::Context,
    inherited: &Table,
    options: &super::LoadOptions,
) -> Extracted {
    let (blank, statements, projection, unconditional) = project(text);
    if !projection.contains("{%") {
        return collect(&blank, &statements);
    }
    let mut seed = inherited.clone();
    let mut candidates = collect(&blank, unconditional.iter().map(|&i| &statements[i]));
    candidates.shift_paths(inherited, options);
    options.merge_vars(&mut seed, candidates.vars);
    if candidates.typed.is_empty() {
        let _ = crate::vars::resolve_in_context(&mut seed, engine, extra);
    } else {
        let _ = resolve_typed(&mut seed, extra, &candidates.typed, |s, ctx, _| {
            engine.render(s, ctx)
        });
    }
    let mut ctx = extra.clone();
    ctx.insert("vars", &seed);
    match engine.render(&projection, &ctx) {
        Ok(selected) => collect(
            &blank,
            selected.split(';').filter_map(|index| {
                index
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| statements.get(i))
            }),
        ),
        Err(_) => collect(&blank, &statements),
    }
}

/// End (exclusive) of the Tera tag opening at `start`.
fn tag_end(text: &str, start: usize) -> Option<usize> {
    let tail = &text[start..];
    if let Some(comment) = tail.strip_prefix("{#") {
        return comment.find("#}").map(|n| start + 2 + n + 2);
    }
    let close: &[u8] = if tail.starts_with("{{") { b"}}" } else { b"%}" };
    tera_tag_end(&tail[2..], close).map(|n| start + 2 + n)
}

/// End (exclusive) of the TOML string opening at `i`; unterminated strings
/// stop at the end of their line (multi-line ones run to the end).
fn string_end(text: &str, i: usize) -> usize {
    let b = text.as_bytes();
    let quote = b[i];
    let basic = quote == b'"';
    let multi = b[i..].starts_with(&[quote; 3]);
    let mut j = i + if multi { 3 } else { 1 };
    while j < b.len() {
        match b[j] {
            b'\\' if basic => j += 2,
            c if c == quote && !multi => return j + 1,
            c if c == quote => {
                // A closing run may carry up to two content quotes before it.
                let run = b[j..].iter().take_while(|c| **c == quote).count();
                if run >= 3 {
                    return j + run.min(5);
                }
                j += run;
            }
            b'\n' if !multi => return j,
            _ => j += 1,
        }
    }
    b.len()
}

/// End (exclusive) of the assignment starting at `start`: the first newline
/// outside strings, Tera tags and brackets.
fn statement_end(text: &str, start: usize) -> usize {
    let b = text.as_bytes();
    let mut brackets = Vec::new();
    let mut i = start;
    // Recovery candidates belong to their open container and are discarded
    // when it closes, so valid multiline inline tables remain intact.
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = string_end(text, i),
            b'{' if matches!(b.get(i + 1), Some(b'%' | b'#' | b'{')) => {
                i = tag_end(text, i).unwrap_or(b.len());
            }
            b'[' | b'{' => {
                brackets.push((b[i], None));
                i += 1;
            }
            b']' | b'}' => {
                brackets.pop();
                i += 1;
            }
            b'\n' if brackets.is_empty() => return i,
            b'\n' => {
                let (opener, recovery) = brackets.last_mut().unwrap();
                let next = text[i + 1..].lines().next().unwrap_or("").trim();
                if next.starts_with('[') && next.parse::<Table>().is_ok() {
                    recovery.get_or_insert(i);
                }
                if split_key(next)
                    .is_some_and(|eq| format!("{}= 0", &next[..eq]).parse::<Table>().is_ok())
                {
                    let candidate = *recovery.get_or_insert(i);
                    // Assignments are legal inside inline tables, not arrays.
                    if *opener == b'[' {
                        return candidate;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    brackets
        .iter()
        .filter_map(|(_, recovery)| *recovery)
        .min()
        .unwrap_or(b.len())
}

fn parse(text: &str, span: &Range<usize>) -> Result<Table, (toml::de::Error, Range<usize>)> {
    text.parse::<Table>().map_err(|_| {
        // Re-parse at the statement's own offset so the error span indexes
        // the whole document.
        let padded = format!("{}{text}", " ".repeat(span.start));
        let err = padded.parse::<Table>().expect_err("statement is invalid");
        (err, span.clone())
    })
}

fn header(text: &str, span: Range<usize>, target: &mut Target, out: &mut Extracted) {
    let source = text[span.clone()].trim_end();
    let array = source.starts_with("[[");
    let table = match parse(source, &span) {
        Ok(table) => table,
        Err(err) => {
            out.errors.push(err);
            *target = Target::Skip;
            return;
        }
    };
    let mut path = Vec::new();
    let mut current = &table;
    while let Some((key, value)) = current.iter().next() {
        path.push(key.clone());
        match value {
            Value::Table(t) => current = t,
            Value::Array(items) => match items.first() {
                Some(Value::Table(t)) => current = t,
                _ => break,
            },
            _ => break,
        }
    }
    if path.first().map(String::as_str) != Some("vars") {
        *target = Target::Skip;
        return;
    }
    path.remove(0);
    if array {
        let Some((last, parent)) = path.split_last() else {
            *target = Target::Skip;
            return;
        };
        if let Some(table) = descend(&mut out.vars, parent) {
            match table
                .entry(last.clone())
                .or_insert_with(|| Value::Array(Vec::new()))
            {
                Value::Array(items) => items.push(Value::Table(Table::new())),
                other => *other = Value::Array(vec![Value::Table(Table::new())]),
            }
        }
    } else {
        descend(&mut out.vars, &path);
    }
    *target = Target::Vars(path);
}

/// The table at `path`, creating it; arrays of tables yield their last element.
fn descend<'a>(root: &'a mut Table, path: &[String]) -> Option<&'a mut Table> {
    let mut current = root;
    for key in path {
        let entry = current
            .entry(key.clone())
            .or_insert_with(|| Value::Table(Table::new()));
        if !matches!(entry, Value::Table(_) | Value::Array(_)) {
            *entry = Value::Table(Table::new());
        }
        current = match entry {
            Value::Table(t) => t,
            Value::Array(items) => match items.last_mut() {
                Some(Value::Table(t)) => t,
                _ => return None,
            },
            _ => unreachable!(),
        };
    }
    Some(current)
}

fn overlay(base: &mut Table, new: Table) {
    for (key, value) in new {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(b)), Value::Table(n)) => overlay(b, n),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// The key of `statement` up to its first `=` outside quotes.
fn split_key(statement: &str) -> Option<usize> {
    let b = statement.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = string_end(statement, i),
            b'=' => return Some(i),
            b'\n' => return None,
            _ => i += 1,
        }
    }
    None
}

/// `rhs` with control tags and comments outside strings blanked, and whether
/// an expression tag (`{{ }}`) or any control tag appears outside strings.
fn scan_value(rhs: &str) -> (String, bool, bool) {
    let b = rhs.as_bytes();
    let mut clean = String::with_capacity(rhs.len());
    let (mut expr, mut control) = (false, false);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let end = string_end(rhs, i);
                clean.push_str(&rhs[i..end]);
                i = end;
            }
            b'{' if matches!(b.get(i + 1), Some(b'%' | b'#' | b'{')) => {
                let end = tag_end(rhs, i).unwrap_or(b.len());
                if b[i + 1] == b'{' {
                    expr = true;
                    clean.push_str(&rhs[i..end]);
                } else {
                    control = true;
                    clean.extend(
                        rhs[i..end]
                            .chars()
                            .map(|c| if c == '\n' { '\n' } else { ' ' }),
                    );
                }
                i = end;
            }
            _ => {
                let len = rhs[i..].chars().next().map_or(1, char::len_utf8);
                clean.push_str(&rhs[i..i + len]);
                i += len;
            }
        }
    }
    (clean, expr, control)
}

fn assignment(text: &str, span: Range<usize>, target: &Target, out: &mut Extracted) {
    if matches!(target, Target::Skip) {
        return;
    }
    let statement = &text[span.clone()];
    let Some(eq) = split_key(statement) else {
        if !statement.trim().is_empty() && relevant(statement, target) {
            let err = parse(statement, &span).expect_err("key without a value is invalid");
            out.errors.push(err);
        }
        return;
    };
    if !relevant(statement, target) {
        return;
    }
    let key = &statement[..eq];
    let rhs = &statement[eq + 1..];
    let (clean, expr, control) = scan_value(rhs);
    let valid_clean = !expr && format!("v = {clean}").parse::<Table>().is_ok();
    let templated = expr || (control && !valid_clean);
    let parsed = if templated {
        // Only the key has to be valid now; the value is typed once rendered.
        let probe = format!("{key}= 0\n");
        match parse(&probe, &span) {
            Ok(table) => {
                let mut path = Vec::new();
                let mut value = Value::String(rhs.trim().to_owned());
                let mut shape = Value::Table(table);
                while let Value::Table(t) = shape {
                    let Some((k, v)) = t.into_iter().next() else {
                        break;
                    };
                    path.push(k);
                    shape = v;
                }
                let leaf = path.clone();
                for key in path.iter().rev() {
                    value = Value::Table(Table::from_iter([(key.clone(), value)]));
                }
                let Value::Table(table) = value else {
                    return;
                };
                let mut typed = Vec::new();
                if let Target::Vars(base) = target {
                    let mut current = &out.vars;
                    for key in base {
                        let index = match current.get(key) {
                            Some(Value::Array(items)) => {
                                let Some((i, Value::Table(t))) =
                                    items.iter().enumerate().next_back()
                                else {
                                    return;
                                };
                                current = t;
                                Some(i)
                            }
                            Some(Value::Table(t)) => {
                                current = t;
                                None
                            }
                            _ => return,
                        };
                        typed.push((key.clone(), index));
                    }
                    typed.extend(leaf.into_iter().map(|k| (k, None)));
                } else {
                    typed.extend(leaf.into_iter().skip(1).map(|k| (k, None)));
                }
                if !typed.is_empty() {
                    out.typed.push(typed);
                }
                table
            }
            Err(err) => {
                out.errors.push(err);
                return;
            }
        }
    } else {
        match parse(&format!("{key}={clean}"), &span) {
            Ok(table) => table,
            Err(err) => {
                out.errors.push(err);
                return;
            }
        }
    };
    match target {
        Target::Vars(path) => {
            if let Some(table) = descend(&mut out.vars, path) {
                overlay(table, parsed);
            }
        }
        Target::Root => {
            if let Some(Value::Table(vars)) = parsed
                .into_iter()
                .find_map(|(k, v)| (k == "vars").then_some(v))
            {
                overlay(&mut out.vars, vars);
            }
        }
        Target::Skip => {}
    }
}

/// At the document root only `vars…` assignments matter.
fn relevant(statement: &str, target: &Target) -> bool {
    if !matches!(target, Target::Root) {
        return true;
    }
    let key = statement.trim_start();
    ["vars", "\"vars\"", "'vars'"].iter().any(|name| {
        key.strip_prefix(name)
            .is_some_and(|rest| rest.trim_start().starts_with(['.', '=']))
    })
}

/// Re-type a rendered template candidate from its rendered text.
pub(super) fn typed_value(rendered: &str) -> Option<Value> {
    let mut table = format!("v = {rendered}").parse::<Table>().ok()?;
    table.remove("v")
}

/// Re-evaluate original expressions against each newly typed context. A
/// dependent expression rendered against a provisional string must not be
/// frozen before the referenced value acquires its actual TOML type.
pub(super) fn resolve_typed(
    vars: &mut Table,
    extra: &tera::Context,
    paths: &[TypedPath],
    mut render: impl FnMut(&str, &tera::Context, usize) -> crate::Result<String>,
) -> crate::Result<()> {
    let original = vars.clone();
    let mut ctx = extra.clone();
    let max_iter = crate::vars::DEFAULT_MAX_RESOLVE_ITERATIONS;
    for iteration in 0..max_iter {
        ctx.insert("vars", &*vars);
        let mut next = Table::new();
        let mut error = None;
        for (key, value) in &original {
            match crate::vars::render_value(value, &mut |s, ctx| render(s, ctx, iteration), &ctx) {
                Ok(value) => {
                    next.insert(key.clone(), value);
                }
                Err(err) => {
                    error = Some(err);
                }
            }
        }
        retype(&mut next, paths);
        for (key, value) in vars.iter() {
            if !next.contains_key(key) {
                next.insert(key.clone(), value.clone());
            }
        }
        if next == *vars {
            return error.map_or(Ok(()), Err);
        }
        *vars = next;
    }
    Err(crate::Error::ResolveNotConverged {
        iterations: max_iter,
    })
}

/// Replace rendered template candidates by their typed value.
pub(super) fn retype(vars: &mut Table, paths: &[TypedPath]) {
    fn at(table: &mut Table, path: &[(String, Option<usize>)]) {
        match path {
            [] => {}
            [(last, None)] => {
                if let Some(Value::String(text)) = table.get(last)
                    && let Some(value) = typed_value(text)
                {
                    table.insert(last.clone(), value);
                }
            }
            [(head, index), rest @ ..] => match (table.get_mut(head), index) {
                (Some(Value::Table(t)), None) => at(t, rest),
                (Some(Value::Array(items)), Some(index)) => {
                    if let Some(Value::Table(t)) = items.get_mut(*index) {
                        at(t, rest);
                    }
                }
                _ => {}
            },
        }
    }
    for path in paths {
        at(vars, path);
    }
}

/// `text` with Tera comments outside TOML strings replaced by spaces of the
/// same length, so a value can be parsed as TOML with offsets intact.
pub(super) fn blank_tera_comments(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("{#") {
        return text.into();
    }
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let end = string_end(text, i);
                out.push_str(&text[i..end]);
                i = end;
            }
            b'{' if b.get(i + 1) == Some(&b'#') => {
                let end = tag_end(text, i).unwrap_or(b.len());
                out.extend(
                    text.as_bytes()[i..end]
                        .iter()
                        .map(|&b| if b == b'\n' { '\n' } else { ' ' }),
                );
                i = end;
            }
            _ => {
                let len = text[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[i..i + len]);
                i += len;
            }
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_assignment_on_its_own() {
        let text = concat!(
            "# {{ nope }}\n",
            "root = 1\n",
            "vars.dotted = 'd'\n",
            "[vars] # note\n",
            "ok = 'fine'\n",
            "bad = ???\n",
            "port = {{ vars.base + 1 }}\n",
            "pick = {% if a %}1{% else %}2{% endif %}\n",
            "tail = 1 {% endif %}\n",
            "{% if x %}\n",
            "[vars.nested]\n",
            "cond = \"\"\"a\n[b]\n\"\"\"\n",
            "{% endif %}\n",
            "[other]\n",
            "ignored = ???\n",
        );
        let out = extract(text);
        assert_eq!(out.vars["dotted"].as_str(), Some("d"));
        assert_eq!(out.vars["ok"].as_str(), Some("fine"));
        assert_eq!(out.vars["nested"]["cond"].as_str(), Some("a\n[b]\n"));
        assert_eq!(out.vars["port"].as_str(), Some("{{ vars.base + 1 }}"));
        assert_eq!(
            out.vars["pick"].as_str(),
            Some("{% if a %}1{% else %}2{% endif %}")
        );
        assert_eq!(out.vars["tail"].as_integer(), Some(1));
        assert!(!out.vars.contains_key("bad") && !out.vars.contains_key("ignored"));
        assert_eq!(
            out.typed,
            [vec![("port".into(), None)], vec![("pick".into(), None)]]
        );
        assert_eq!(out.errors.len(), 1);
        let (err, span) = &out.errors[0];
        assert_eq!(&text[span.clone()], "bad = ???");
        assert_eq!(err.span().map(|s| s.start), Some(span.start + 6));
    }

    #[test]
    fn typed_values_follow_rendered_text() {
        assert_eq!(typed_value("8001"), Some(Value::Integer(8001)));
        assert_eq!(typed_value("true"), Some(Value::Boolean(true)));
        assert_eq!(typed_value("bare"), None);
        let mut vars: Table = "a = '1'\nb = 'x'\n[t]\nc = '[1, 2]'\n".parse().unwrap();
        retype(
            &mut vars,
            &[
                vec![("a".into(), None)],
                vec![("b".into(), None)],
                vec![("t".into(), None), ("c".into(), None)],
            ],
        );
        assert_eq!(vars["a"].as_integer(), Some(1));
        assert_eq!(vars["b"].as_str(), Some("x"));
        assert_eq!(vars["t"]["c"].as_array().map(Vec::len), Some(2));
    }
}
