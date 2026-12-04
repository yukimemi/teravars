//! Binding capture for runtime expressions that also read load-time names.
//!
//! A deferred tag such as `{{ group ~ vars.suffix }}` is evaluated later, in a
//! context that knows `group` but not what `vars.suffix` meant in the source
//! that declared it. Instead of discarding that context, the load pass asks
//! Tera itself for every static reference the tag reads and embeds the typed
//! values in a self-contained template:
//!
//! ```text
//! {% set vars = {"suffix": "local"} %}{{ group ~ vars.suffix }}
//! ```
//!
//! Only the attributes the expression names are captured, so a large `env`
//! or `vars` table does not leak wholesale into every deferred string.

use std::collections::BTreeMap;

use tera::Value;
use tera::value::ValueKind;

use crate::{Error, Result};

/// A load-time reference read by a deferred expression: the root name and the
/// statically known attribute path below it. An empty path captures the whole
/// root.
#[derive(Debug, Clone)]
pub(super) struct Capture {
    pub(super) root: String,
    pub(super) path: Vec<String>,
    /// Byte ranges of the references inside the expression. Only recorded for
    /// `loop`, which Tera cannot rebind: its value is substituted in place.
    pub(super) spans: Vec<std::ops::Range<usize>>,
}

const LOOP: &str = "loop";

impl Capture {
    /// Expression reading this reference, yielding `none` when it is not defined
    /// at the point of emission so it falls through to the dispatch context.
    /// Every step is checked: Tera cannot index into an undefined value.
    pub(super) fn guarded(&self) -> String {
        let mut access = self.root.clone();
        // `loop` is no variable: only `loop.attribute` can be tested.
        let mut defined = if self.root == LOOP {
            Vec::new()
        } else {
            vec![format!("{access} is defined")]
        };
        for segment in &self.path {
            if !segment.is_empty()
                && is_start(segment.as_bytes()[0])
                && segment.bytes().all(is_part)
            {
                access.push('.');
                access.push_str(segment);
            } else {
                access.push('[');
                push_string(&mut access, segment);
                access.push(']');
            }
            defined.push(format!("{access} is defined"));
        }
        format!("({access} if {} else none)", defined.join(" and "))
    }
}

/// Distinct roots in order of first appearance.
pub(super) fn roots(captures: &[Capture]) -> Vec<&str> {
    let mut roots: Vec<&str> = Vec::new();
    for capture in captures {
        if capture.root != LOOP && !roots.contains(&capture.root.as_str()) {
            roots.push(&capture.root);
        }
    }
    roots
}

const KEYWORDS: &[&str] = &[
    "and", "or", "not", "in", "if", "else", "true", "false", "none", "True", "False", "None",
];

fn is_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// End of the string literal opening at `start` (exclusive), honouring
/// backslash escapes. An unterminated literal runs to the end.
fn string_end(b: &[u8], start: usize) -> usize {
    let quote = b[start];
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            c if c == quote => return i + 1,
            _ => i += 1,
        }
    }
    b.len()
}

struct Comprehension<'a> {
    names: Vec<&'a str>,
    body: std::ops::Range<usize>,
    condition: std::ops::Range<usize>,
}

fn comprehensions(expression: &str) -> Vec<Comprehension<'_>> {
    let b = expression.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        match b[i] {
            c if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'"' | b'\'' | b'`' => i = string_end(b, i),
            c if is_start(c) => {
                i += 1;
                while i < b.len() && is_part(b[i]) {
                    i += 1;
                }
            }
            _ => i += expression[i..].chars().next().unwrap().len_utf8(),
        }
        tokens.push((start, &expression[start..i]));
    }
    let mut scopes = Vec::new();
    for (open, &(start, token)) in tokens.iter().enumerate() {
        if token != "[" {
            continue;
        }
        let mut depth = 0usize;
        let mut binding = None;
        let mut iterable = None;
        let mut condition = None;
        for (j, &(offset, word)) in tokens.iter().enumerate().skip(open + 1) {
            match word {
                "[" | "{" | "(" => depth += 1,
                "]" if depth == 0 => {
                    if let (Some(f), Some(n)) = (binding, iterable) {
                        scopes.push(Comprehension {
                            names: tokens[f + 1..n]
                                .iter()
                                .map(|&(_, name)| name)
                                .filter(|name| {
                                    name.as_bytes().first().is_some_and(|&c| is_start(c))
                                })
                                .collect(),
                            body: start + 1..tokens[n].0,
                            condition: condition.unwrap_or(offset)..offset,
                        });
                    }
                    break;
                }
                "]" | "}" | ")" => depth = depth.saturating_sub(1),
                "for" if depth == 0 && binding.is_none() => binding = Some(j),
                "in" if depth == 0 && binding.is_some() && iterable.is_none() => iterable = Some(j),
                "if" if depth == 0 && iterable.is_some() && condition.is_none() => {
                    condition = Some(offset)
                }
                _ => {}
            }
        }
    }
    scopes
}

/// Static references to `roots` inside `expression`, as the longest attribute
/// path made only of `.name` and `["literal"]` steps.
pub(super) fn static_captures(expression: &str, roots: &[&str]) -> Vec<Capture> {
    let b = expression.as_bytes();
    let scopes = if expression.contains("for") {
        comprehensions(expression)
    } else {
        Vec::new()
    };
    let mut found: Vec<Capture> = Vec::new();
    let mut after_is = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if matches!(c, b'"' | b'\'' | b'`') {
            i = string_end(b, i);
            after_is = false;
        } else if is_start(c) {
            let start = i;
            while i < b.len() && is_part(b[i]) {
                i += 1;
            }
            let word = &expression[start..i];
            let before = expression[..start].trim_end();
            let rest = expression[i..].trim_start();
            let skip = before.ends_with(['.', '|'])
                || before.ends_with("::")
                || rest.starts_with('(')
                || (rest.starts_with('=') && !rest.starts_with("=="))
                || KEYWORDS.contains(&word);
            if word == "is" {
                after_is = true;
            } else if after_is {
                // The test name after `is` / `is not`.
                after_is = word == "not";
            } else if !skip
                && roots.contains(&word)
                && !scopes.iter().any(|scope| {
                    scope.names.contains(&word)
                        && (scope.body.contains(&start) || scope.condition.contains(&start))
                })
            {
                let mut path = Vec::new();
                loop {
                    if word == LOOP && !path.is_empty() {
                        break;
                    }
                    let tail = &expression[i..];
                    if let Some(attr) = tail.strip_prefix('.')
                        && attr.as_bytes().first().is_some_and(|b| is_start(*b))
                    {
                        let len = attr.bytes().take_while(|b| is_part(*b)).count();
                        path.push(attr[..len].to_owned());
                        i += 1 + len;
                    } else if let Some(inner) = tail.strip_prefix('[') {
                        let open = 1 + inner.len() - inner.trim_start().len();
                        let Some(quote @ (b'"' | b'\'')) = tail.as_bytes().get(open).copied()
                        else {
                            break;
                        };
                        let end = string_end(tail.as_bytes(), open);
                        if end < open + 2 || tail.as_bytes()[end - 1] != quote {
                            break;
                        }
                        let literal = &tail[open + 1..end - 1];
                        let after = &tail[end..];
                        let trimmed = after.trim_start();
                        if !trimmed.starts_with(']') || literal.contains('\\') {
                            break;
                        }
                        path.push(literal.to_owned());
                        i += end + (after.len() - trimmed.len()) + 1;
                    } else {
                        break;
                    }
                }
                if word == LOOP && path.is_empty() {
                    continue;
                }
                #[allow(clippy::single_range_in_vec_init)]
                let spans = if word == LOOP {
                    vec![start..i]
                } else {
                    Vec::new()
                };
                found.push(Capture {
                    root: word.to_owned(),
                    path,
                    spans,
                });
            }
        } else {
            after_is = false;
            i += 1;
        }
    }

    let mut out: Vec<Capture> = Vec::new();
    for capture in &found {
        let whole = found
            .iter()
            .any(|c| c.root == capture.root && c.path.is_empty());
        let shadowed = found.iter().any(|c| {
            c.root == capture.root
                && c.path.len() < capture.path.len()
                && capture.path.starts_with(&c.path)
        });
        if whole && !capture.path.is_empty() || shadowed {
            continue;
        }
        match out
            .iter_mut()
            .find(|c| c.root == capture.root && c.path == capture.path)
        {
            Some(existing) => existing.spans.extend(capture.spans.iter().cloned()),
            None => out.push(capture.clone()),
        }
    }
    out
}

/// The tag text with each captured `loop.attribute` replaced by its value.
/// `offset` is where the expression starts inside `tag`.
pub(super) fn substitute_loop(
    tag: &str,
    offset: usize,
    captures: &[Capture],
    values: &[Option<Value>],
) -> Result<String> {
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (capture, value) in captures.iter().zip(values) {
        let Some(value) = value else { continue };
        if capture.root != LOOP {
            continue;
        }
        let mut text = String::new();
        literal(value, &mut text)?;
        for span in &capture.spans {
            edits.push((offset + span.start..offset + span.end, text.clone()));
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut out = tag.to_owned();
    for (range, text) in edits {
        out.replace_range(range, &text);
    }
    Ok(out)
}

enum Node {
    Leaf(Value),
    Map(BTreeMap<String, Node>),
}

fn insert(node: &mut Node, path: &[String], value: Value) {
    match path.split_first() {
        None => *node = Node::Leaf(value),
        Some((head, tail)) => {
            if let Node::Leaf(_) = node {
                return;
            }
            let Node::Map(map) = node else { return };
            let child = map
                .entry(head.clone())
                .or_insert_with(|| Node::Map(BTreeMap::new()));
            insert(child, tail, value);
        }
    }
}

/// `{% set root = … %}` statements binding the captured values, in the order
/// the roots first appear. `values` parallels `captures`; `None` marks a
/// reference that was not defined at emission. `defined` parallels [`roots`]:
/// a root that exists but none of whose named attributes do is bound to an
/// empty map, so the dispatch context cannot supply what the source lacked.
pub(super) fn prelude(
    captures: &[Capture],
    values: Vec<Option<Value>>,
    defined: &[bool],
) -> Result<String> {
    let mut out = String::new();
    for (root, defined) in roots(captures).into_iter().zip(defined) {
        let mut node = Node::Map(BTreeMap::new());
        let mut any = false;
        for (capture, value) in captures.iter().zip(&values) {
            if let (true, Some(value)) = (capture.root == root, value) {
                insert(&mut node, &capture.path, value.clone());
                any = true;
            }
        }
        if !any && !defined {
            continue;
        }
        out.push_str("{% set ");
        out.push_str(root);
        out.push_str(" = ");
        node_literal(&node, &mut out)?;
        out.push_str(" %}");
    }
    Ok(out)
}

fn node_literal(node: &Node, out: &mut String) -> Result<()> {
    match node {
        Node::Leaf(value) => literal(value, out),
        Node::Map(map) => {
            out.push('{');
            for (i, (key, child)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                push_string(out, key);
                out.push_str(": ");
                node_literal(child, out)?;
            }
            out.push('}');
            Ok(())
        }
    }
}

fn push_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Serialize a Tera value as a Tera literal that evaluates back to it.
pub(super) fn literal(value: &Value, out: &mut String) -> Result<()> {
    let unsupported = |what: &str| {
        Error::Render(format!(
            "cannot capture a {what} load-time value into a deferred runtime expression"
        ))
    };
    match value.kind() {
        ValueKind::Undefined | ValueKind::None => out.push_str("none"),
        ValueKind::Bool => out.push_str(if value.as_bool() == Some(true) {
            "true"
        } else {
            "false"
        }),
        ValueKind::U64 | ValueKind::I64 | ValueKind::U128 | ValueKind::I128 => {
            match (value.as_i128(), value.as_u128()) {
                (Some(n), _) => out.push_str(&n.to_string()),
                (None, Some(n)) => out.push_str(&n.to_string()),
                _ => return Err(unsupported("integer")),
            }
        }
        ValueKind::F64 => {
            let f = value.as_f64().ok_or_else(|| unsupported("float"))?;
            if !f.is_finite() {
                return Err(unsupported("non-finite float"));
            }
            let text = f.to_string();
            out.push_str(&text);
            if !text.contains('.') {
                out.push_str(".0");
            }
        }
        ValueKind::String => push_string(out, value.as_str().unwrap_or_default()),
        ValueKind::Array => {
            out.push('[');
            for (i, item) in value.as_array().unwrap_or_default().iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                literal(item, out)?;
            }
            out.push(']');
        }
        ValueKind::Map => {
            let mut entries = Vec::new();
            for (key, item) in value.as_map().into_iter().flatten() {
                let key = key
                    .as_str()
                    .ok_or_else(|| unsupported("non-string map key"))?;
                entries.push((key, item));
            }
            entries.sort_by_key(|(key, _)| *key);
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                push_string(out, key);
                out.push_str(": ");
                literal(item, out)?;
            }
            out.push('}');
        }
        _ => return Err(unsupported("binary")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(root: &str, path: &[&str]) -> Capture {
        Capture {
            root: root.into(),
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            spans: Vec::new(),
        }
    }

    fn paths(expression: &str, roots: &[&str]) -> Vec<String> {
        static_captures(expression, roots)
            .into_iter()
            .map(|c| format!("{}:{}", c.root, c.path.join("/")))
            .collect()
    }

    #[test]
    fn static_paths_stop_at_dynamic_steps() {
        let roots = ["vars", "env", "x"];
        assert_eq!(paths("group ~ vars.a.b", &roots), ["vars:a/b"]);
        assert_eq!(paths(r#"vars["a"]['b'].c"#, &roots), ["vars:a/b/c"]);
        assert_eq!(paths("vars.a[x]", &roots), ["vars:a", "x:"]);
        assert_eq!(paths("vars[x] ~ vars.a", &roots), ["vars:", "x:"]);
        assert_eq!(
            paths("vars.a ~ vars.a.b ~ vars.c", &roots),
            ["vars:a", "vars:c"]
        );
        assert_eq!(paths("x | upper ~ env.HOME", &roots), ["x:", "env:HOME"]);
    }

    #[test]
    fn static_paths_ignore_non_references() {
        let roots = ["vars", "x", "defined"];
        assert_eq!(paths(r#""vars.a" ~ 'x'"#, &roots), Vec::<String>::new());
        assert_eq!(
            paths("f(x=1) ~ y.x ~ y is defined", &roots),
            Vec::<String>::new()
        );
        assert_eq!(paths("a | x(vars=1) ~ vars.k", &roots), ["vars:k"]);
        assert_eq!(paths("x is not defined", &roots), ["x:"]);
    }

    #[test]
    fn comprehension_bindings_are_not_captured() {
        let roots = ["x", "vars"];
        assert_eq!(
            paths("[x for x in vars.items if x]", &roots),
            ["vars:items"]
        );
        assert_eq!(paths("[x for x in x] ~ x", &roots), ["x:"]);
        assert_eq!(
            paths("[[x for x in vars.items] for x in x]", &roots),
            ["vars:items", "x:"]
        );
    }

    #[test]
    fn literals_round_trip_through_tera() {
        let tera = tera::Tera::default();
        let value = Value::from_serializable(&serde_json::json!({
            "s": "a\"b\\c\nd\te'f`g{{ h }}{% i %}é",
            "n": [1, -2, 2.5, 3.0, true, false, null],
            "m": {"k": {"deep": [[], {}]}},
            "empty": "",
        }));
        let captures = [capture("vars", &[])];
        let prelude = prelude(&captures, vec![Some(value.clone())], &[true]).unwrap();
        let rendered = tera
            .render_str(
                &format!("{prelude}{{{{ vars.s }}}}|{{{{ vars.n | length }}}}|{{{{ vars.m.k.deep | length }}}}"),
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(rendered, "a\"b\\c\nd\te'f`g{{ h }}{% i %}é|7|2");
        let mut literal_text = String::new();
        literal(&value, &mut literal_text).unwrap();
        let mut ctx = tera::Context::new();
        ctx.insert("v0", &value);
        let same = tera
            .render_str(
                &format!("{{% set v = {literal_text} %}}{{{{ v == v0 }}}}"),
                &ctx,
                false,
            )
            .unwrap();
        assert_eq!(same, "true");
    }

    #[test]
    fn prelude_keeps_only_the_named_attributes() {
        let captures = [
            capture("vars", &["a", "b"]),
            capture("vars", &["c"]),
            capture("env", &["HOME"]),
            capture("gone", &[]),
        ];
        let values = vec![
            Some(Value::from("1")),
            Some(Value::from(2)),
            Some(Value::from("/h")),
            None,
        ];
        assert_eq!(
            prelude(&captures, values, &[true, true, false]).unwrap(),
            r#"{% set vars = {"a": {"b": "1"}, "c": 2} %}{% set env = {"HOME": "/h"} %}"#
        );
    }
}
