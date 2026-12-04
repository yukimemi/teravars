//! Opt-in rendering of decoded string values with the native Tera 1 engine.
//!
//! Tera 2 rejects or reinterprets valid Tera 1 syntax (dotted numeric array
//! indices such as `items.0`, the `as_str` filter, Tera 1 `now()` / `date`
//! semantics). Rewriting those expressions would need a full Tera 1 grammar,
//! so this path hands the template to the real Tera 1 renderer instead.
//!
//! A [`tera::Context`] cannot be enumerated, so the Tera 1 context is built
//! from the identifiers that occur in the template: every word is looked up in
//! the Tera 2 context and copied over when present. Over-approximating the
//! referenced names is harmless — an extra binding is never read.

use std::collections::HashSet;

use crate::{Error, Result};

pub(super) fn render(src: &str, ctx: &tera::Context) -> Result<String> {
    let mut ctx1 = tera1::Context::new();
    let mut seen = HashSet::new();
    let mut rest = src;
    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
        rest = &rest[start..];
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let word = &rest[..len];
        rest = &rest[len..];
        if !seen.insert(word) {
            continue;
        }
        if let Some(value) = ctx.get(word) {
            let value = tera1::to_value(value).map_err(|e| Error::Render(e.to_string()))?;
            ctx1.insert(word, &value);
        }
    }
    tera1::Tera::one_off(src, &ctx1, false).map_err(|e| {
        let mut messages = vec![e.to_string()];
        let mut current: &dyn std::error::Error = &e;
        while let Some(source) = current.source() {
            messages.push(source.to_string());
            current = source;
        }
        Error::Render(messages.join(": "))
    })
}
