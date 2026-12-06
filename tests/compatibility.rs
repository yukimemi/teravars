#![cfg(feature = "merge")]

use std::fs;
use tempfile::TempDir;
use teravars::{
    ConfigSource, Context, DiagnosticKind, Engine, Error, LoadOptions, MergePolicy, RenderMode,
    VarsScope, load_merged_rendered, load_merged_report, load_merged_sources_with,
    load_merged_with,
};

#[test]
fn expanded_include_is_valid_toml() {
    let dir = TempDir::new().unwrap();
    let child = dir.path().join("child.toml");
    fs::write(&child, "[vars]\neditor = 'nvim'\n").unwrap();
    let mut ctx = Context::new();
    ctx.insert(
        "env",
        &std::collections::BTreeMap::from([("USERPROFILE", dir.path().to_str().unwrap())]),
    );
    let report = load_merged_rendered(
        [ConfigSource::string(
            "todoke",
            "include = [\"{{ env.USERPROFILE }}/child.toml\"]\ncommand = '{{ vars.editor }}'\n",
        )],
        &mut Engine::new(),
        &ctx,
    )
    .unwrap();
    let parsed: toml::Table = report.rendered_root().unwrap().parse().unwrap();
    assert_eq!(
        parsed["include"][0].as_str(),
        Some(format!("{}/child.toml", dir.path().display()).as_str())
    );
    assert_eq!(parsed["command"].as_str(), Some("nvim"));
}

#[test]
fn expanded_include_filename_is_not_rendered_twice() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    let filename = "{{ missing }}.toml";
    fs::write(dir.path().join(filename), "[vars]\neditor = 'nvim'\n").unwrap();
    fs::write(
        &root,
        "include = ['{{ filename }}'] {# trailing comment #}\ncommand = '{{ vars.editor }}'\n",
    )
    .unwrap();
    let mut ctx = Context::new();
    ctx.insert("filename", filename);
    let result =
        load_merged_rendered([ConfigSource::path(root)], &mut Engine::new(), &ctx).unwrap();
    let parsed: toml::Table = result.rendered_root().unwrap().parse().unwrap();
    assert_eq!(parsed["include"][0].as_str(), Some(filename));
    assert_eq!(result.merged.config["command"].as_str(), Some("nvim"));
}

#[test]
fn hard_link_cycle_is_rejected() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    fs::write(&root, "include = ['alias.toml']\n").unwrap();
    fs::hard_link(&root, dir.path().join("alias.toml")).unwrap();
    assert!(matches!(
        load_merged_with(
            [root],
            &mut Engine::new(),
            &Context::new(),
            &LoadOptions::new()
        ),
        Err(Error::IncludeCycle { .. })
    ));
}

#[test]
fn hard_linked_sibling_includes_are_duplicates() {
    let dir = TempDir::new().unwrap();
    let child = dir.path().join("child.toml");
    fs::write(&child, "value = 1\n").unwrap();
    fs::hard_link(&child, dir.path().join("alias.toml")).unwrap();
    let root = dir.path().join("root.toml");
    fs::write(&root, "include = ['child.toml', 'alias.toml']\n").unwrap();
    let err = load_merged_with(
        [root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::IncludeCycle { .. }));
}

#[test]
fn hard_linked_roots_are_duplicates() {
    let dir = TempDir::new().unwrap();
    let first = dir.path().join("first.toml");
    let second = dir.path().join("second.toml");
    fs::write(&first, "value = 1\n").unwrap();
    fs::hard_link(&first, &second).unwrap();
    let err = load_merged_with(
        [first, second],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::IncludeCycle { .. }));
}

#[test]
fn repeated_root_is_rejected_by_default() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    fs::write(&root, "value = 1\n").unwrap();
    assert!(matches!(
        load_merged_with(
            [root.clone(), root],
            &mut Engine::new(),
            &Context::new(),
            &LoadOptions::new(),
        ),
        Err(Error::IncludeCycle { .. })
    ));
}

#[test]
fn duplicate_string_names_are_rejected_even_with_independent_roots() {
    for independent in [false, true] {
        let report = load_merged_report(
            [
                ConfigSource::string("duplicate.toml", "a = 1\n"),
                ConfigSource::string("duplicate.toml", "b = 2\n"),
            ],
            &mut Engine::new(),
            &Context::new(),
            &LoadOptions::new().independent_roots(independent),
        );
        assert!(matches!(
            report.error,
            Some(Error::IncludeCycle { path }) if path == std::path::Path::new("duplicate.toml")
        ));
    }
}

#[test]
fn invalid_render_retains_text_and_include_vars() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    fs::write(dir.path().join("child.toml"), "[vars]\neditor = 'nvim'\n").unwrap();
    fs::write(&root, "include = ['child.toml']\ncommand = '{{ vars.editor }} {{ runtime }}'\nbad = {{ vars.editor }}\n").unwrap();
    let report = load_merged_report(
        [root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new().defer("runtime"),
    );
    assert_eq!(report.rendered.merged.vars["editor"].as_str(), Some("nvim"));
    assert!(
        report
            .rendered
            .rendered_root()
            .unwrap()
            .contains("nvim {{ runtime }}")
    );
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::RenderedToml(_)
    ));
    assert_eq!(report.diagnostics[0].location.line, Some(3));
    assert!(report.error.is_some());
    assert!(!report.diagnostics[0].recovered);
}

#[test]
fn sibling_scope_isolated_but_parent_sees_children() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    fs::write(dir.path().join("a.toml"), "[vars]\nfirst = 'one'\n").unwrap();
    fs::write(
        dir.path().join("b.toml"),
        "[vars]\nsecond = '{{ vars.first | default(value=\"two\") }}'\n",
    )
    .unwrap();
    fs::write(
        &root,
        "include = ['a.toml', 'b.toml']\ncommand = '{{ vars.first }} {{ vars.second }}'\n",
    )
    .unwrap();
    let isolated = load_merged_with(
        [&root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new().with_vars_scope(VarsScope::SiblingIsolated),
    )
    .unwrap();
    assert_eq!(isolated.config["command"].as_str(), Some("one two"));
    let cumulative = load_merged_with(
        [&root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new(),
    )
    .unwrap();
    assert_eq!(cumulative.config["command"].as_str(), Some("one one"));
}

#[test]
fn isolated_failure_keeps_successful_siblings_and_nested_contributions() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    fs::write(&root, "include = ['a.toml', 'b.toml']\n").unwrap();
    fs::write(
        dir.path().join("a.toml"),
        "[vars]\neditor = 'nvim'\nitems = ['a']\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("b.toml"),
        "include = ['leaf.toml', 'bad.toml']\n",
    )
    .unwrap();
    fs::write(dir.path().join("leaf.toml"), "[vars]\nitems = ['leaf']\n").unwrap();
    fs::write(dir.path().join("bad.toml"), "bad = [\n").unwrap();
    let report = load_merged_report(
        [root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new().with_vars_scope(VarsScope::SiblingIsolated),
    );
    assert!(report.error.is_some());
    let merged = report.rendered.merged;
    assert_eq!(merged.vars["editor"].as_str(), Some("nvim"));
    assert_eq!(
        merged.vars["items"],
        toml::Value::Array(vec!["a".into(), "leaf".into()])
    );
    assert_eq!(merged.config["vars"].as_table(), Some(&merged.vars));
}

#[test]
fn nested_sibling_scope_preserves_inherited_arrays_once() {
    let dir = TempDir::new().unwrap();
    let base = dir.path().join("base.toml");
    let root = dir.path().join("root.toml");
    fs::write(&base, "[vars]\nitems = ['base']\n").unwrap();
    fs::write(
        dir.path().join("leaf.toml"),
        "[vars]\nleaf = 'L'\nitems = ['leaf']\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("mid.toml"),
        "include = ['leaf.toml']\nmid_seen = '{{ vars.leaf }}'\n[vars]\nmid = 'M'\nitems = ['mid']\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("other.toml"),
        "other_seen = '{{ vars.leaf | default(value=\"-\") }}{{ vars.mid | default(value=\"-\") }}'\n[vars]\nitems = ['other']\n",
    )
    .unwrap();
    fs::write(
        &root,
        "include = ['mid.toml', 'other.toml']\nroot_seen = '{{ vars.leaf }}{{ vars.mid }}'\n",
    )
    .unwrap();
    let merged = load_merged_with(
        [base, root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new().with_vars_scope(VarsScope::SiblingIsolated),
    )
    .unwrap();
    assert_eq!(merged.config["mid_seen"].as_str(), Some("L"));
    assert_eq!(merged.config["other_seen"].as_str(), Some("--"));
    assert_eq!(merged.config["root_seen"].as_str(), Some("LM"));
    for items in [&merged.vars["items"], &merged.config["vars"]["items"]] {
        let items: Vec<_> = items
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(items, ["base", "leaf", "mid", "other"]);
    }
}

#[test]
fn nested_failure_has_ancestry() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    fs::write(&root, "include = ['mid.toml']\n").unwrap();
    fs::write(dir.path().join("mid.toml"), "include = ['leaf.toml']\n").unwrap();
    fs::write(dir.path().join("leaf.toml"), "include = 42\n").unwrap();
    let report = load_merged_report(
        [root],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new(),
    );
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::InvalidInclude(_)
    ));
    assert_eq!(report.diagnostics[0].included_from.len(), 2);
}

#[test]
fn ambiguous_include_report_has_source_location_and_ancestry() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("root.toml");
    let child = dir.path().join("child.toml");
    fs::write(&root, "include = ['child.toml']\n").unwrap();
    let declaration = "include = ['machine.toml']";
    let mut ctx = Context::new();
    ctx.insert("show_app", &false);
    for suffix in ["", "ready = '{{ vars.ready }}'\n"] {
        let raw = format!("{{% if show_app %}}\n[app]\n{{% endif %}}\n{declaration}\n{suffix}");
        fs::write(&child, &raw).unwrap();
        let report = load_merged_report([&root], &mut Engine::new(), &ctx, &LoadOptions::new());
        assert!(report.error.is_some());
        let diagnostic = &report.diagnostics[0];
        assert!(matches!(diagnostic.kind, DiagnosticKind::InvalidInclude(_)));
        assert_eq!(diagnostic.location.line, Some(4));
        assert_eq!(diagnostic.location.column, Some(1));
        assert_eq!(&raw[diagnostic.location.span.clone().unwrap()], declaration);
        assert_eq!(diagnostic.included_from.len(), 1);
        assert_eq!(
            diagnostic.included_from[0].source.as_path(),
            Some(root.as_path())
        );
    }
}

#[test]
fn nested_home_relative_includes() {
    let dir = TempDir::new_in(dirs::home_dir().unwrap()).unwrap();
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    fs::write(dir.path().join("leaf.toml"), "[vars]\neditor = 'nvim'\n").unwrap();
    fs::write(
        dir.path().join("mid.toml"),
        format!("include = ['~/{name}/leaf.toml']\n"),
    )
    .unwrap();
    let root = format!("include = ['~/{name}/mid.toml']\ncommand = '{{{{ vars.editor }}}}'\n");
    let report = load_merged_rendered(
        [ConfigSource::string("root", &root)],
        &mut Engine::new(),
        &Context::new(),
    )
    .unwrap();
    assert_eq!(report.sources.len(), 3);
    assert_eq!(report.merged.config["command"].as_str(), Some("nvim"));
}

#[test]
fn merge_before_render_recovery_rolls_back_failed_root_and_include_visits() {
    let dir = TempDir::new().unwrap();
    let child = dir.path().join("child.toml");
    let malformed = dir.path().join("malformed.toml");
    let valid = dir.path().join("valid.toml");
    fs::write(&child, "[vars]\neditor = 'nvim'\n").unwrap();
    fs::write(&malformed, "include = ['child.toml']\nbad = [\n").unwrap();
    fs::write(
        &valid,
        "include = ['child.toml']\ncommand = '{{ vars.editor }}'\n",
    )
    .unwrap();
    let report = load_merged_report(
        [
            ConfigSource::string("defaults", "command = 'default'\n"),
            ConfigSource::path(&malformed),
            ConfigSource::path(dir.path().join("missing.toml")),
            ConfigSource::path(&valid),
        ],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new()
            .with_render_mode(RenderMode::MergeBeforeRender)
            .merge_policy("vars", MergePolicy::ShallowTable)
            .recover_errors(true),
    );
    assert_eq!(report.diagnostics.len(), 2);
    assert!(report.error.is_none());
    assert!(report.diagnostics.iter().all(|d| d.recovered));
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::SourceToml(_)
    ));
    assert_eq!(
        report.rendered.merged.config["command"].as_str(),
        Some("nvim")
    );
}

#[test]
fn final_render_failure_is_fatal_after_recovered_source_error() {
    let report = load_merged_report(
        [
            ConfigSource::string("base", "command = '{{ missing }}'\n"),
            ConfigSource::string("bad", "bad = [\n"),
        ],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new()
            .with_render_mode(RenderMode::MergeBeforeRender)
            .recover_errors(true),
    );
    assert!(matches!(report.error, Some(Error::Render(_))));
    assert_eq!(report.diagnostics.len(), 2);
    assert!(report.diagnostics[0].recovered);
    assert!(!report.diagnostics[1].recovered);
}

fn legacy_options() -> LoadOptions {
    LoadOptions::new()
        .with_render_mode(RenderMode::MergeBeforeRender)
        .default_merge_policy(MergePolicy::Replace)
        .merge_policy("apps", MergePolicy::AppendArray)
        .merge_policy("vars", MergePolicy::ShallowTable)
        .recover_errors(true)
        .preserve_unresolved(true)
        .defer("args")
        .defer("args_list")
        .defer_prefix("file_")
        .defer_function("now")
}

#[test]
fn shun_indirect_runtime_and_comment_only() {
    let source = ConfigSource::string(
        "config.toml",
        r#"
[vars]
runtime = "{{ args }}"

[[apps]]
name = "literal {# comment #}"
path = "prefix {{ vars.runtime }}"
"#,
    );
    for (raw, comments) in [(false, false), (true, false), (false, true), (true, true)] {
        let report = load_merged_report(
            [source.clone()],
            &mut Engine::new(),
            &Context::new(),
            &legacy_options()
                .raw_vars_single_pass(raw)
                .preserve_comment_only(comments),
        );
        assert!(report.error.is_none() && report.diagnostics.is_empty());
        let merged = report.rendered.merged;
        let app = &merged.config["apps"][0];
        assert_eq!(
            app["name"].as_str(),
            Some(if comments {
                "literal {# comment #}"
            } else {
                "literal "
            })
        );
        assert_eq!(
            app["path"].as_str(),
            Some(if raw {
                "prefix {{ args }}"
            } else {
                "prefix {{ vars.runtime }}"
            })
        );
        assert_eq!(merged.vars["runtime"].as_str(), Some("{{ args }}"));
    }
}

#[test]
fn shun_independent_hard_link_roots() {
    let dir = TempDir::new().unwrap();
    let base = dir.path().join("config.toml");
    let alias = dir.path().join("config.alias.toml");
    fs::write(&base, "[[apps]]\nname = 'Tool'\npath = 'tool'\n").unwrap();
    fs::hard_link(&base, &alias).unwrap();
    let report = load_merged_report(
        [base, alias],
        &mut Engine::new(),
        &Context::new(),
        &legacy_options().independent_roots(true),
    );
    assert!(report.error.is_none() && report.diagnostics.is_empty());
    let apps = report.rendered.merged.config["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 2);
    assert!(apps.iter().all(|app| app["name"].as_str() == Some("Tool")));
}

#[test]
fn independent_roots_keep_tree_duplicates_and_rollback() {
    let dir = TempDir::new().unwrap();
    let child = dir.path().join("child.toml");
    fs::write(&child, "[[apps]]\nname = 'Tool'\n").unwrap();
    fs::hard_link(&child, dir.path().join("alias.toml")).unwrap();
    let first = dir.path().join("first.toml");
    let bad = dir.path().join("bad.toml");
    let cycle = dir.path().join("cycle.toml");
    let hard_cycle = dir.path().join("hard-cycle.toml");
    fs::write(&first, "include = ['child.toml']").unwrap();
    fs::write(&bad, "include = ['child.toml', 'alias.toml']").unwrap();
    fs::write(&cycle, "include = ['cycle.toml']").unwrap();
    fs::write(&hard_cycle, "include = ['cycle-alias.toml']").unwrap();
    fs::hard_link(&hard_cycle, dir.path().join("cycle-alias.toml")).unwrap();
    let report = load_merged_report(
        [first.clone(), bad, cycle, hard_cycle, first],
        &mut Engine::new(),
        &Context::new(),
        &legacy_options().independent_roots(true),
    );
    assert!(report.error.is_none());
    assert_eq!(report.diagnostics.len(), 3);
    assert!(report.diagnostics.iter().all(|d| d.recovered));
    assert_eq!(
        report.rendered.merged.config["apps"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn single_pass_uses_final_raw_vars_and_preserves_direct_runtime() {
    let report = load_merged_report(
        [
            ConfigSource::string(
                "base",
                r#"
indirect = "{{ vars.runtime }} {{ vars.label }}"
direct = "{{ args }} {{ vars.label }}"
chain = "{{ vars.chain }}"
plain = "{{ vars.label }}"
[vars]
runtime = "{{ args_list.0 }}"
label = "old"
chain = "{{ vars.label }}"
"#,
            ),
            ConfigSource::string("local", "[vars]\nlabel = 'new'"),
        ],
        &mut Engine::new(),
        &Context::new(),
        &legacy_options().raw_vars_single_pass(true),
    );
    assert!(report.error.is_none() && report.diagnostics.is_empty());
    let merged = report.rendered.merged;
    assert_eq!(
        merged.config["indirect"].as_str(),
        Some("{{ args_list.0 }} new")
    );
    assert_eq!(
        merged.config["direct"].as_str(),
        Some("{{ args }} {{ vars.label }}")
    );
    assert_eq!(merged.config["chain"].as_str(), Some("{{ vars.label }}"));
    assert_eq!(merged.config["plain"].as_str(), Some("new"));
    assert_eq!(merged.vars["chain"].as_str(), Some("{{ vars.label }}"));
    assert_eq!(merged.vars, *merged.config["vars"].as_table().unwrap());
}

#[test]
fn comment_preservation_distinguishes_real_tags() {
    let report = load_merged_report(
        [ConfigSource::string(
            "base",
            r#"
literal = "before {# {{ missing }} {% if false %} #} after {# second #}"
mixed = "before {# comment #}{{ vars.label }}"
control = "{# comment #}{% if true %}yes{% endif %}"
unterminated = "open {# x"
raw = "{# {{ missing }} #} {% raw %}{{ q }}{% endraw %}"
[vars]
label = "value"
"#,
        )],
        &mut Engine::new(),
        &Context::new(),
        &legacy_options().preserve_comment_only(true),
    );
    assert!(report.error.is_none() && report.diagnostics.is_empty());
    let config = report.rendered.merged.config;
    assert_eq!(
        config["literal"].as_str(),
        Some("before {# {{ missing }} {% if false %} #} after {# second #}")
    );
    assert_eq!(config["mixed"].as_str(), Some("before value"));
    assert_eq!(config["control"].as_str(), Some("yes"));
    assert_eq!(config["unterminated"].as_str(), Some("open {# x"));
    assert_eq!(config["raw"].as_str(), Some(" {{ q }}"));
}

#[test]
fn string_compatibility_options_require_merge_before_render() {
    for options in [
        LoadOptions::new().raw_vars_single_pass(true),
        LoadOptions::new().preserve_comment_only(true),
    ] {
        let report = load_merged_report(
            [ConfigSource::string("base", "value = 1")],
            &mut Engine::new(),
            &Context::new(),
            &options,
        );
        assert!(matches!(report.error, Some(Error::Extract(_))));
    }
}

fn whole_options() -> LoadOptions {
    LoadOptions::new()
        .with_render_mode(RenderMode::MergeBeforeRender)
        .preserve_unresolved(true)
        .raw_vars_single_pass(true)
        .preserve_comment_only(true)
        .defer("args")
        .defer("args_list")
        .defer_prefix("file_")
}

#[test]
fn whole_value_deferral_matches_shun_load_time_boundaries() {
    let options = whole_options();
    let load = |options: &LoadOptions, template: &str| {
        let source = format!(
            "[vars]\nargs = 'member'\nfile_path = 'path'\n[app]\nvalue = '''{template}'''\n"
        );
        let merged = load_merged_sources_with(
            [ConfigSource::string("base", source)],
            &mut Engine::new(),
            &Context::new(),
            options,
        )
        .unwrap();
        merged.config["app"]["value"].as_str().unwrap().to_owned()
    };
    let whole = options.clone().whole_value_deferral(true);
    for template in [
        "args {{ now() }}",
        "{{ now() }} args_list",
        "{{ 'args' }} {{ 42 }}",
        "{# args #}{{ 42 }}",
        "{% raw %}file_path{% endraw %}{{ 42 }}",
        "file_path {{ 42 }}",
        "args.0 {{ 42 }}",
        "日本語 args {{ 42 }}",
        "{{ args_list.0 }}",
    ] {
        assert_eq!(load(&whole, template), template, "{template}");
    }
    for (template, expected) in [
        ("{{ vars.args }} {{ vars.file_path }}", "member path"),
        (".args {{ 42 }}", ".args 42"),
        ("argsx {{ 42 }}", "argsx 42"),
        ("my_args {{ 42 }}", "my_args 42"),
        ("日本語args {{ 42 }}", "日本語args 42"),
        ("args日本語 {{ 42 }}", "args日本語 42"),
    ] {
        assert_eq!(load(&whole, template), expected, "{template}");
    }
    assert_eq!(load(&options, "args {{ 42 }}"), "args 42");
    let deferred = whole.defer_function("now");
    assert_eq!(load(&deferred, "{{ now() }}"), "{{ now() }}");
    assert_eq!(load(&deferred, "{{ vars.args }}"), "member");
}

#[test]
fn whole_value_deferral_requires_merge_before_render() {
    let report = load_merged_report(
        [ConfigSource::string("base", "value = '{{ 42 }}'")],
        &mut Engine::new(),
        &Context::new(),
        &LoadOptions::new().whole_value_deferral(true),
    );
    let err = report.error.unwrap();
    assert!(matches!(err, Error::Extract(_)));
    assert!(err.to_string().contains("whole_value_deferral"), "{err}");
}
