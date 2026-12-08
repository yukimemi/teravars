use tera::{Context, Function, FunctionResult, Tera};

use crate::Result;
use crate::comments::strip_toml_comments;
use crate::helpers;

pub struct Engine {
    tera: Tera,
}

impl Engine {
    /// Create an engine with Tera built-ins and all feature-enabled helpers,
    /// including the optional official `tera-contrib` groups.
    pub fn new() -> Self {
        let mut tera = Tera::default();
        helpers::register_default(&mut tera);
        Self { tera }
    }

    /// Create an engine with only Tera built-ins, regardless of Cargo features.
    pub fn new_minimal() -> Self {
        Self {
            tera: Tera::default(),
        }
    }

    pub fn register_function<F, Res>(&mut self, name: &str, f: F)
    where
        F: Function<Res>,
        Res: FunctionResult,
    {
        self.tera.register_function(name.to_string(), f);
    }

    pub fn render(&mut self, src: &str, ctx: &Context) -> Result<String> {
        // autoescape is disabled: these templates render TOML config values
        // (paths, commands, URLs), not HTML — escaping `&`/`<`/`>` would corrupt them.
        Ok(self.tera.render_str(src, ctx, false)?)
    }

    /// Render a whole TOML document, ignoring its `#` comments.
    ///
    /// Same as [`render`](Self::render) except the source is passed through
    /// [`strip_toml_comments`] first, so Tera never sees comment text. Use
    /// this for any template that *is* a TOML file: a commented-out sample
    /// line (`# port = "{{ vars.example }}"`) or a note quoting teravars
    /// syntax (`# disable with {% if false %}`) would otherwise render — and
    /// usually fail the whole load. `load_merged` does
    /// this for every file it reads.
    ///
    /// A `#` inside a string or a Tera delimiter is untouched; see
    /// [`strip_toml_comments`] for the exact rules.
    pub fn render_toml(&mut self, src: &str, ctx: &Context) -> Result<String> {
        self.render(&strip_toml_comments(src), ctx)
    }

    pub fn tera_mut(&mut self) -> &mut Tera {
        &mut self.tera
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_substitutes_variable() {
        let mut engine = Engine::new();
        let mut ctx = Context::new();
        ctx.insert("name", "world");
        let out = engine.render("hello {{ name }}", &ctx).unwrap();
        assert_eq!(out, "hello world");
    }

    #[test]
    fn render_toml_leaves_comments_unrendered() {
        let mut engine = Engine::new();
        let mut ctx = Context::new();
        ctx.insert("name", "world");
        let src = concat!(
            "# sample: greeting = \"{{ undefined_var }}\"\n",
            "# disable: {% if false %}\n",
            "greeting = \"{{ name }}\"\n",
        );

        // `render` still fails on the comment — it renders arbitrary text and
        // has no way to know `#` starts a TOML comment.
        assert!(engine.render(src, &ctx).is_err());

        let out = engine.render_toml(src, &ctx).unwrap();
        assert_eq!(out, "\n\ngreeting = \"world\"\n");
    }

    #[test]
    fn render_toml_with_multiline_raw_tag_strips_comments() {
        let mut engine = Engine::new();
        let src = "x = '''{% raw\n%}{# literal{% endraw %}''' # {{ missing }}";
        let out = engine.render_toml(src, &Context::new()).unwrap();
        assert_eq!(out, "x = '''{# literal''' ");
    }

    #[test]
    fn new_minimal_has_no_default_helpers() {
        let mut engine = Engine::new_minimal();
        let ctx = Context::new();
        let err = engine
            .render(r#"{{ env(name="PATH") }}"#, &ctx)
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("env") || msg.contains("not found"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn register_function_overrides_helper() {
        use tera::{Kwargs, State, TeraResult, Value};

        let mut engine = Engine::new();
        engine.register_function(
            "custom",
            |_kwargs: Kwargs, _state: &State| -> TeraResult<Value> { Ok(Value::from("ok")) },
        );
        let out = engine.render("{{ custom() }}", &Context::new()).unwrap();
        assert_eq!(out, "ok");
    }

    #[cfg(feature = "std-helpers")]
    #[test]
    fn hash_and_port_offset_filters_work_end_to_end() {
        let mut engine = Engine::new();
        let mut ctx = Context::new();
        ctx.insert("branch", "feature/auth");

        // Same input always renders to the same number.
        let p1 = engine
            .render(
                r#"{{ branch | hash | port_offset(start=3000, range=1000) }}"#,
                &ctx,
            )
            .unwrap();
        let p2 = engine
            .render(
                r#"{{ branch | hash | port_offset(start=3000, range=1000) }}"#,
                &ctx,
            )
            .unwrap();
        assert_eq!(p1, p2, "deterministic across renders");

        let n: u64 = p1.parse().expect("port should be a u64-shaped string");
        assert!(
            (3000..4000).contains(&n),
            "port {n} should land in [3000, 4000)"
        );

        // Different input should produce a different (very likely) port.
        ctx.insert("branch", "feature/billing");
        let p3 = engine
            .render(
                r#"{{ branch | hash | port_offset(start=3000, range=1000) }}"#,
                &ctx,
            )
            .unwrap();
        assert_ne!(
            p1, p3,
            "different branch → different port (collision unlikely)"
        );
    }
}
