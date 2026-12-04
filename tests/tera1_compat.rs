#![cfg(feature = "tera1-compat")]

//! Tera 1 reference comparisons for `LoadOptions::tera1_compat`. Every
//! expectation about rendered text is checked against `tera1::Tera::one_off`
//! (the native engine), not just hard-coded.

use teravars::{ConfigSource, Context, Engine, LoadOptions, RenderMode, load_merged_sources_with};

fn options(compat: bool) -> LoadOptions {
    LoadOptions::new()
        .with_render_mode(RenderMode::MergeBeforeRender)
        .preserve_unresolved(true)
        .raw_vars_single_pass(true)
        .preserve_comment_only(true)
        .defer("args")
        .defer("args_list")
        .defer_prefix("file_")
        .tera1_compat(compat)
}

fn ctx() -> Context {
    let mut ctx = Context::new();
    ctx.insert("os", "testos");
    ctx
}

/// Load `[vars]` plus `value = '<template>'` and return the rendered value.
fn load_with(options: &LoadOptions, vars: &str, template: &str) -> Result<String, teravars::Error> {
    assert!(!template.contains("'''"));
    let toml = format!("[vars]\n{vars}\n[app]\nvalue = '''{template}'''\n");
    let merged = load_merged_sources_with(
        [ConfigSource::string("t", toml)],
        &mut Engine::new(),
        &ctx(),
        options,
    )?;
    Ok(merged.config["app"]["value"].as_str().unwrap().to_owned())
}

fn load(template: &str) -> String {
    load_with(&options(true), "", template).unwrap()
}

/// What native Tera 1 renders for the same template and `vars`.
fn native(template: &str, vars: &str) -> String {
    let vars: toml::Table = vars.parse().unwrap();
    let mut ctx = tera1::Context::new();
    ctx.insert("vars", &vars);
    ctx.insert("os", "testos");
    tera1::Tera::one_off(template, &ctx, false).unwrap()
}

fn assert_native(template: &str, vars: &str) {
    assert_eq!(
        load_with(&options(true), vars, template).unwrap(),
        native(template, vars),
        "template: {template}"
    );
}

#[test]
fn dotted_numeric_index_matches_tera1() {
    let t = r#"{% set items = ["first", "second"] %}{{ items.0 }}-{{ items.1 }}"#;
    assert_eq!(native(t, ""), "first-second");
    assert_native(t, "");
}

#[test]
fn default_engine_keeps_tera2_behavior() {
    let t = r#"{% set items = ["first", "second"] %}{{ items.0 }}"#;
    // Not opted in: Tera 2 cannot render it and the literal is preserved.
    assert_eq!(load_with(&options(false), "", t).unwrap(), t);
    assert_eq!(load_with(&options(true), "", t).unwrap(), "first");
}

#[test]
fn bracket_and_nested_access_match_tera1() {
    let vars = "list = ['a', 'b', 'c']\nmap = { inner = { names = ['x', 'y'] } }\n";
    for t in [
        "{{ vars.list[1] }}",
        "{{ vars.list.2 }}",
        "{{ vars.map.inner.names.1 }}",
        "{{ vars.map.inner.names[0] }}",
        "{{ vars.map['inner'].names.0 }}",
        "{% set i = 2 %}{{ vars.list[i] }}",
        "{% for n in vars.map.inner.names %}{{ loop.index0 }}{{ n }}{% endfor %}",
    ] {
        assert_native(t, vars);
    }
}

#[test]
fn literals_comments_and_raw_are_not_rewritten() {
    for t in [
        "items.0 and 1.0 and v1.2.3",
        r#"{{ "items.0" }}"#,
        "{{ 'a.0' ~ \"b.1\" }}",
        "{# items.0 #}{{ 1 }}kept",
        "{% raw %}{{ items.0 }}{% endraw %}",
        "{{ 1.5 + 2.0 }}",
        r#"{{ "x.0.y" | replace(from=".0", to="!") }}"#,
    ] {
        assert_native(t, "");
    }
}

#[test]
fn legacy_builtins_match_tera1() {
    for t in [
        "{{ 42 | as_str }}",
        r#"{{ 0 | date(format="%Y-%m-%d %H:%M", timezone="UTC") }}"#,
        r#"{{ "2024-03-05T06:07:08Z" | date(format="%d/%m/%Y") }}"#,
        r#"{{ 86400 | date(format="%A", timezone="Asia/Tokyo") }}"#,
    ] {
        assert_native(t, "");
    }
}

#[test]
fn now_is_evaluated_at_load_time_unless_deferred() {
    let timestamp = "{{ now(timestamp=true) }}";
    let read_now = || native(timestamp, "").parse::<i64>().unwrap();
    let before = read_now();
    let stamp = load(timestamp).parse::<i64>().unwrap();
    let after = read_now();
    assert!((before..=after).contains(&stamp));

    let rendered = load("{{ now() }}");
    assert!(
        rendered.contains('T') && !rendered.contains("{{"),
        "{rendered}"
    );

    let year = load(r#"{{ now(utc=true) | date(format="%Y") }}"#);
    assert_eq!(year.len(), 4);
    assert!(year.bytes().all(|b| b.is_ascii_digit()), "{year}");
    let before: u32 = year.parse().unwrap();
    assert!((2020..2200).contains(&before));

    // A runtime dependency anywhere in the string keeps the whole string.
    assert_eq!(load("{{ now() }} {{ args }}"), "{{ now() }} {{ args }}");

    // Explicitly deferred `now` is preserved even in compat mode.
    let deferred = options(true).defer_function("now");
    assert_eq!(
        load_with(&deferred, "", "{{ now() }}").unwrap(),
        "{{ now() }}"
    );
    assert_eq!(load_with(&deferred, "", timestamp).unwrap(), timestamp);
}

#[test]
fn deferred_runtime_templates_are_preserved() {
    for t in [
        "{{ args_list.0 }}",
        "{% for a in args_list %}{{ a }}{% endfor %}",
        "{% if file_ext %}x{% endif %}",
        "{{ vars.x }} {{ file_path }}",
    ] {
        assert_eq!(load_with(&options(true), "x = 'v'", t).unwrap(), t);
    }
}

#[test]
fn whole_value_deferral_matches_shun_load_time_boundaries() {
    let whole = options(true).whole_value_deferral(true);
    let vars = "args = 'member'\nfile_path = 'path'";
    // Shun's contains_bare_ident scans the entire string, not just tags.
    for t in [
        "args {{ now() }}",
        "{{ now() }} args_list",
        "{{ 'args' }} {{ 42 }}",
        "{# args #}{{ 42 }}",
        "{% raw %}file_path{% endraw %}{{ 42 }}",
        "file_path {{ 42 }}",
        "args.0 {{ 42 }}",
        "日本語 args {{ 42 }}",
    ] {
        assert_eq!(load_with(&whole, vars, t).unwrap(), t, "{t}");
    }
    for t in [
        "{{ vars.args }} {{ vars.file_path }}",
        ".args {{ 42 }}",
        "argsx {{ 42 }}",
        "my_args {{ 42 }}",
        "日本語args {{ 42 }}",
        "args日本語 {{ 42 }}",
    ] {
        assert_eq!(load_with(&whole, vars, t).unwrap(), native(t, vars), "{t}");
    }
    // Existing tag-only behavior remains independently selectable.
    let t = "args {{ 42 }}";
    assert_native(t, vars);
    let deferred = whole.defer_function("now");
    assert_eq!(
        load_with(&deferred, "", "{{ now() }}").unwrap(),
        "{{ now() }}"
    );
    assert_eq!(
        load_with(&deferred, vars, "{{ vars.args }}").unwrap(),
        "member"
    );
}

#[test]
fn whole_value_deferral_requires_merge_before_render() {
    let err = load_with(
        &LoadOptions::new().whole_value_deferral(true),
        "",
        "{{ 42 }}",
    )
    .unwrap_err();
    assert!(err.to_string().contains("whole_value_deferral"), "{err}");
}

#[test]
fn unresolved_values_are_preserved_or_fail_per_option() {
    let t = "{{ missing.0 }}";
    assert_eq!(load(t), t);
    assert_eq!(load("{{ vars.nope[1] }}"), "{{ vars.nope[1] }}");
    let strict = LoadOptions::new()
        .with_render_mode(RenderMode::MergeBeforeRender)
        .tera1_compat(true);
    let err = load_with(&strict, "", t).unwrap_err();
    assert!(err.to_string().contains("missing"), "{err}");
}

#[test]
fn vars_remain_raw_and_context_values_are_visible() {
    let merged = load_merged_sources_with(
        [ConfigSource::string(
            "t",
            "[vars]\nlist = ['a', 'b']\nraw = '{{ vars.list.1 }}'\n[app]\nv = '{{ vars.raw }}/{{ os }}'\n",
        )],
        &mut Engine::new(),
        &ctx(),
        &options(true),
    )
    .unwrap();
    // Single pass against raw vars: `raw` is substituted verbatim.
    assert_eq!(
        merged.config["app"]["v"].as_str(),
        Some("{{ vars.list.1 }}/testos")
    );
    assert_eq!(merged.vars["raw"].as_str(), Some("{{ vars.list.1 }}"));
}

#[test]
fn native_include_and_resolved_vars() {
    let dir = tempfile::tempdir().unwrap();
    let template = r#"{% set items = ["first"] %}{{ items.0 }}"#;
    let mut ctx = ctx();
    ctx.insert("paths", &["child.toml"]);
    let mut native_ctx = tera1::Context::new();
    native_ctx.insert("paths", &["child.toml"]);
    let include = "{{ paths.0 }}";
    let child = tera1::Tera::one_off(include, &native_ctx, false).unwrap();
    assert_eq!(child, "child.toml");
    std::fs::write(
        dir.path().join(child),
        format!("[vars]\nvalue = '{template}'\n"),
    )
    .unwrap();
    let root = dir.path().join("root.toml");
    std::fs::write(
        &root,
        format!("include = ['{include}']\nvalue = '{{{{ vars.value }}}}'\n"),
    )
    .unwrap();
    let merged = load_merged_sources_with(
        [ConfigSource::path(&root)],
        &mut Engine::new(),
        &ctx,
        &options(true)
            .raw_vars_single_pass(false)
            .preserve_unresolved(false),
    )
    .unwrap();
    assert_eq!(
        merged.vars["value"].as_str(),
        Some(native(template, "").as_str())
    );
    assert_eq!(merged.config["value"].as_str(), Some(template));
}

#[test]
fn requires_merge_before_render() {
    let err = load_merged_sources_with(
        [ConfigSource::string("t", "a = 1\n")],
        &mut Engine::new(),
        &ctx(),
        &LoadOptions::new().tera1_compat(true),
    )
    .unwrap_err();
    assert!(err.to_string().contains("tera1_compat"), "{err}");
}
