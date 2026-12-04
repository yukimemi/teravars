use tera::Context;
use toml::{Table, Value};

use crate::Engine;
use crate::Result;
use crate::comments::{strip_toml_comments, tera_tag_end, trim_tera_tag};
use crate::error::Error;

pub const DEFAULT_MAX_RESOLVE_ITERATIONS: usize = 10;

/// Carve the `[vars]` table out of a raw TOML+Tera document.
///
/// Comments are stripped first ([`strip_toml_comments`]), so a commented-out
/// `# a = "1"` never becomes a var and a section header with a trailing note
/// (`[vars] # app vars`) is still recognized.
pub fn extract_vars(text: &str) -> Result<Table> {
    let text = strip_toml_comments(text);
    let raw = extract_vars_section(&text);
    if raw.trim().is_empty() {
        return Ok(Table::new());
    }
    let parsed: Table = raw
        .parse()
        .map_err(|e: toml::de::Error| Error::Extract(e.to_string()))?;
    Ok(match parsed.get("vars") {
        Some(Value::Table(t)) => t.clone(),
        _ => Table::new(),
    })
}

fn extract_vars_section(text: &str) -> String {
    let mut out = String::new();
    let mut in_vars = false;
    let mut block_depth: usize = 0;
    let mut multiline_tag_open = false;

    for line in text.lines() {
        let trimmed = line.trim();

        if multiline_tag_open {
            if trimmed.contains("%}") {
                multiline_tag_open = false;
            }
            continue;
        }

        // A line is a Tera *control* line only when its trimmed form starts
        // with `{%`. A TOML `key = "...{% if %}..."` line has `{%` embedded
        // in its value and must be preserved into the extracted vars.
        //
        // Known limitation: a continuation line of a multi-line TOML triple-
        // quoted string that itself starts with `{%` is still classified as
        // a control line. This text-based extractor does not track TOML
        // string state across lines, so multi-line [vars] literals whose
        // inner lines lead with `{%` are not supported — keep such templates
        // on a single line (the documented [vars] style) or hoist them out
        // of [vars].
        if trimmed.starts_with("{%") {
            let scan = scan_tera_tags(trimmed);
            if scan.unterminated {
                multiline_tag_open = true;
                continue;
            }
            block_depth = block_depth
                .saturating_add(scan.opens)
                .saturating_sub(scan.closes);
            continue;
        }

        if block_depth > 0 {
            continue;
        }

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if trimmed == "[vars]" || trimmed.starts_with("[vars.") {
                in_vars = true;
                out.push_str(line);
                out.push('\n');
            } else {
                in_vars = false;
            }
            continue;
        }

        if in_vars {
            out.push_str(line);
            out.push('\n');
        }
    }

    out
}

pub(crate) struct TagScan {
    pub opens: usize,
    pub closes: usize,
    pub unterminated: bool,
}

pub(crate) fn tera_block_delta(keyword: &str) -> i8 {
    match keyword {
        "if" | "for" | "block" | "macro" | "filter" | "raw" => 1,
        "endif" | "endfor" | "endblock" | "endmacro" | "endfilter" | "endraw" => -1,
        _ => 0,
    }
}

pub(crate) fn scan_tera_tags(line: &str) -> TagScan {
    let mut opens = 0;
    let mut closes = 0;
    let mut unterminated = false;
    let mut s = line;

    while let Some(idx) = s.find("{%") {
        let after = &s[idx + 2..];
        match tera_tag_end(after, b"%}") {
            Some(end) => {
                let body = trim_tera_tag(&after[..end - 2]);
                let first = body.split_whitespace().next().unwrap_or("");
                match tera_block_delta(first) {
                    1 => opens += 1,
                    -1 => closes += 1,
                    _ => {}
                }
                s = &after[end..];
            }
            None => {
                unterminated = true;
                break;
            }
        }
    }

    TagScan {
        opens,
        closes,
        unterminated,
    }
}

pub fn resolve(vars: &mut Table, engine: &mut Engine) -> Result<()> {
    resolve_in_context_with_max_iter(
        vars,
        engine,
        &Context::new(),
        DEFAULT_MAX_RESOLVE_ITERATIONS,
    )
}

pub fn resolve_with_max_iter(vars: &mut Table, engine: &mut Engine, max_iter: usize) -> Result<()> {
    resolve_in_context_with_max_iter(vars, engine, &Context::new(), max_iter)
}

/// Like [`resolve`], but each rendering iteration is performed against a
/// context that already contains the caller-supplied bindings. Use this when
/// `[vars]` entries reference outside data such as `system.*` or any other
/// values the caller has placed into the [`Context`].
pub fn resolve_in_context(
    vars: &mut Table,
    engine: &mut Engine,
    extra_ctx: &Context,
) -> Result<()> {
    resolve_in_context_with_max_iter(vars, engine, extra_ctx, DEFAULT_MAX_RESOLVE_ITERATIONS)
}

pub fn resolve_in_context_with_max_iter(
    vars: &mut Table,
    engine: &mut Engine,
    extra_ctx: &Context,
    max_iter: usize,
) -> Result<()> {
    resolve_with_renderer(vars, extra_ctx, max_iter, |s, ctx, _| engine.render(s, ctx))
}

pub(crate) fn resolve_with_renderer(
    vars: &mut Table,
    extra_ctx: &Context,
    max_iter: usize,
    mut render: impl FnMut(&str, &Context, usize) -> Result<String>,
) -> Result<()> {
    if vars.is_empty() {
        return Ok(());
    }

    // `Context::insert` overwrites the existing entry, so we can clone the
    // caller-supplied context once and refresh only the `vars` binding on
    // each iteration of the fixpoint loop.
    let mut ctx = extra_ctx.clone();
    for iteration in 0..max_iter {
        ctx.insert("vars", &*vars);

        let mut next = Table::new();
        for (k, v) in vars.iter() {
            next.insert(
                k.clone(),
                render_value(v, &mut |s, ctx| render(s, ctx, iteration), &ctx)?,
            );
        }

        let converged = next == *vars;
        *vars = next;
        if converged {
            return Ok(());
        }
    }

    Err(Error::ResolveNotConverged {
        iterations: max_iter,
    })
}

pub fn expand_value(value: &mut Value, engine: &mut Engine, ctx: &Context) -> Result<()> {
    match value {
        Value::String(s) => {
            let rendered = engine.render(s, ctx)?;
            *s = rendered;
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                expand_value(item, engine, ctx)?;
            }
        }
        Value::Table(t) => {
            for (_, v) in t.iter_mut() {
                expand_value(v, engine, ctx)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn render_value(
    v: &Value,
    render: &mut impl FnMut(&str, &Context) -> Result<String>,
    ctx: &Context,
) -> Result<Value> {
    match v {
        Value::String(s) => Ok(Value::String(render(s, ctx)?)),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(render_value(item, render, ctx)?);
            }
            Ok(Value::Array(out))
        }
        Value::Table(t) => {
            let mut out = Table::new();
            for (k, vv) in t {
                out.insert(k.clone(), render_value(vv, render, ctx)?);
            }
            Ok(Value::Table(out))
        }
        other => Ok(other.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_vars_basic() {
        let toml_text = r#"
[other]
foo = "bar"

[vars]
a = "hello"
b = "world"

[server]
port = 8080
"#;
        let vars = extract_vars(toml_text).unwrap();
        assert_eq!(vars.get("a").and_then(|v| v.as_str()), Some("hello"));
        assert_eq!(vars.get("b").and_then(|v| v.as_str()), Some("world"));
        assert_eq!(vars.len(), 2);
    }

    #[test]
    fn extract_vars_with_subsection() {
        let toml_text = r#"
[vars]
a = "1"

[vars.nested]
b = "2"

[other]
c = "3"
"#;
        let vars = extract_vars(toml_text).unwrap();
        assert_eq!(vars.get("a").and_then(|v| v.as_str()), Some("1"));
        let nested = vars.get("nested").and_then(|v| v.as_table()).unwrap();
        assert_eq!(nested.get("b").and_then(|v| v.as_str()), Some("2"));
    }

    #[test]
    fn extract_vars_skips_tera_blocks() {
        let toml_text = r#"
{% set name = "world" %}

[vars]
greeting = "hello"

{% if true %}
ignored = "should not appear"
{% endif %}

[other]
foo = "bar"
"#;
        let vars = extract_vars(toml_text).unwrap();
        assert_eq!(vars.get("greeting").and_then(|v| v.as_str()), Some("hello"));
        assert!(vars.get("ignored").is_none());
    }

    #[test]
    fn extract_vars_empty_when_no_vars_section() {
        let vars = extract_vars("[other]\nfoo = \"bar\"\n").unwrap();
        assert!(vars.is_empty());
    }

    #[test]
    fn resolve_simple_cross_reference() {
        let mut vars = toml::from_str::<Table>(
            r#"
a = "hello"
b = "{{ vars.a }} world"
"#,
        )
        .unwrap();
        let mut engine = Engine::new_minimal();
        resolve(&mut vars, &mut engine).unwrap();
        assert_eq!(vars.get("a").and_then(|v| v.as_str()), Some("hello"));
        assert_eq!(vars.get("b").and_then(|v| v.as_str()), Some("hello world"));
    }

    #[test]
    fn resolve_chained_cross_reference() {
        let mut vars = toml::from_str::<Table>(
            r#"
a = "1"
b = "{{ vars.a }}-2"
c = "{{ vars.b }}-3"
"#,
        )
        .unwrap();
        let mut engine = Engine::new_minimal();
        resolve(&mut vars, &mut engine).unwrap();
        assert_eq!(vars.get("c").and_then(|v| v.as_str()), Some("1-2-3"));
    }

    #[test]
    fn resolve_returns_err_but_keeps_partial_state_on_non_convergence() {
        // Self-referential expansion that grows on every iteration; never reaches a fixed point.
        let mut vars = toml::from_str::<Table>(
            r#"
a = "x{{ vars.a }}"
"#,
        )
        .unwrap();
        let mut engine = Engine::new_minimal();
        let result = resolve_with_max_iter(&mut vars, &mut engine, 3);
        assert!(
            matches!(result, Err(Error::ResolveNotConverged { iterations: 3 })),
            "expected ResolveNotConverged, got: {result:?}"
        );
        let a = vars.get("a").and_then(|v| v.as_str()).unwrap();
        assert!(a.contains("{{ vars.a }}") || a.contains("{{vars.a}}"));
        assert!(a.starts_with('x'));
    }

    #[test]
    fn resolve_handles_nested_tables() {
        let mut vars = toml::from_str::<Table>(
            r#"
host = "example.com"
[server]
url = "https://{{ vars.host }}/api"
"#,
        )
        .unwrap();
        let mut engine = Engine::new_minimal();
        resolve(&mut vars, &mut engine).unwrap();
        let server = vars.get("server").and_then(|v| v.as_table()).unwrap();
        assert_eq!(
            server.get("url").and_then(|v| v.as_str()),
            Some("https://example.com/api")
        );
    }

    #[test]
    fn extract_vars_keeps_value_with_embedded_tera_block() {
        // Regression for issue #21: a `[vars]` value that contains Tera
        // control tags inside its string literal must still be extracted —
        // it is a TOML key=value, not a top-level Tera control line.
        let toml_text = r#"
[vars]
base = '''{% if is_windows() %}win{% else %}unix{% endif %}'''
log_dir = '''{{ vars.base }}/logs'''
"#;
        let vars = extract_vars(toml_text).unwrap();
        assert!(
            vars.get("base").is_some(),
            "vars.base should survive extraction even though its value has {{% if %}}"
        );
        assert!(
            vars.get("log_dir").is_some(),
            "vars.log_dir should survive extraction even though its value has {{% if %}}"
        );
    }

    #[test]
    fn resolve_in_context_sees_extra_bindings() {
        // Regression for issue #21: when a [vars] entry references a value
        // supplied by the caller (e.g. `{{ system.host }}`), resolve must be
        // able to see it; otherwise the entry stays as an unrendered literal
        // and downstream consumers fail with "vars.X not found in context".
        let mut vars = toml::from_str::<Table>(
            r#"
who = "{{ system.host }}"
banner = "host={{ vars.who }}"
"#,
        )
        .unwrap();
        let mut engine = Engine::new_minimal();
        let mut extra = Context::new();
        extra.insert(
            "system",
            &serde_json::json!({
                "host": "myhost",
            }),
        );

        resolve_in_context(&mut vars, &mut engine, &extra).unwrap();

        assert_eq!(vars.get("who").and_then(|v| v.as_str()), Some("myhost"));
        assert_eq!(
            vars.get("banner").and_then(|v| v.as_str()),
            Some("host=myhost"),
        );
    }

    #[test]
    fn expand_value_walks_strings_in_tree() {
        let mut value: Value = toml::from_str(
            r#"
greeting = "hello {{ name }}"
[server]
url = "https://{{ host }}"
ports = ["{{ port }}", 8080]
"#,
        )
        .unwrap();
        let mut engine = Engine::new_minimal();
        let mut ctx = Context::new();
        ctx.insert("name", "world");
        ctx.insert("host", "example.com");
        ctx.insert("port", "8080");

        expand_value(&mut value, &mut engine, &ctx).unwrap();

        assert_eq!(
            value.get("greeting").and_then(|v| v.as_str()),
            Some("hello world")
        );
        let server = value.get("server").and_then(|v| v.as_table()).unwrap();
        assert_eq!(
            server.get("url").and_then(|v| v.as_str()),
            Some("https://example.com")
        );
        let ports = server.get("ports").and_then(|v| v.as_array()).unwrap();
        assert_eq!(ports[0].as_str(), Some("8080"));
        assert_eq!(ports[1].as_integer(), Some(8080));
    }

    #[test]
    fn extract_vars_ignores_comments() {
        // Regression: comments are not config. A commented-out entry must not
        // become a var, a section header with a trailing note must still be
        // recognized, and Tera syntax quoted in a comment must not steer the
        // extractor's block-depth tracking.
        let toml_text = concat!(
            "# [vars]\n",
            "# stray = \"1\"\n",
            "# {% if false %}\n",
            "[vars] # app vars\n",
            "kept = \"yes\"\n",
            "# dropped = \"no\"\n",
            "url = \"https://example.com/#anchor\" # trailing\n",
            "\n",
            "[other]\n",
            "x = 1\n",
        );
        let vars = extract_vars(toml_text).unwrap();
        assert_eq!(vars.get("kept").and_then(|v| v.as_str()), Some("yes"));
        assert_eq!(
            vars.get("url").and_then(|v| v.as_str()),
            Some("https://example.com/#anchor"),
            "a `#` inside a string is data, not a comment"
        );
        assert!(vars.get("dropped").is_none());
        assert!(vars.get("stray").is_none());
        assert_eq!(vars.len(), 2);
    }

    #[test]
    fn extract_vars_handles_whitespace_control_and_quoted_tag_close() {
        let text = r#"
[vars]
before = "yes"
{%- if x == "%} {% if true" -%}
conditional = "no"
{%- endif -%}
after = "yes"
"#;
        let vars = extract_vars(text).unwrap();
        assert_eq!(vars["before"].as_str(), Some("yes"));
        assert!(!vars.contains_key("conditional"));
        assert_eq!(vars["after"].as_str(), Some("yes"));
    }
}
