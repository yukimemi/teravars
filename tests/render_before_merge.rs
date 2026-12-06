#![cfg(feature = "merge")]
//! Opt-in per-source rendering policies a consumer needs to drop its own
//! include loader: comment preservation, tolerant `[vars]` extraction and
//! binding capture for deferred runtime expressions.

use std::fs;

use tempfile::TempDir;
use teravars::{
    ConfigSource, Context, DiagnosticKind, Engine, LoadOptions, LoadReport, SourceStage, VarsScope,
    load_merged_report,
};

fn options() -> LoadOptions {
    ["group", "rule", "cap"]
        .into_iter()
        .fold(LoadOptions::new(), |o, name| o.defer(name))
        .with_vars_scope(VarsScope::SiblingIsolated)
        .preserve_comments(true)
        .tolerant_vars(true)
        .capture_bindings(true)
}

fn report(source: ConfigSource<'_>, options: &LoadOptions) -> LoadReport {
    let mut ctx = Context::new();
    ctx.insert("env", &std::collections::BTreeMap::from([("HOME", "/h")]));
    load_merged_report([source], &mut Engine::new(), &ctx, options)
}

fn text(text: &str) -> LoadReport {
    report(ConfigSource::string("root", text), &options())
}

/// Render a deferred template the way a consumer does at dispatch: the final
/// merged `vars` and a dispatch-only `group`.
fn dispatch(template: &str, vars: &toml::Table) -> String {
    let mut ctx = Context::new();
    ctx.insert("vars", vars);
    ctx.insert("group", "g-");
    ctx.insert(
        "env",
        &std::collections::BTreeMap::from([("HOME", "/dispatch")]),
    );
    Engine::new().render(template, &ctx).unwrap()
}

fn only_root(report: &LoadReport) -> &str {
    &report.rendered.sources.last().unwrap().rendered
}

// ---- comments ---------------------------------------------------------

#[test]
fn comments_survive_rendering_without_being_evaluated() {
    let source = concat!(
        "# header {{ vars.missing }} {% if false %}\n",
        "[vars]\n",
        "a = \"x\" # trailing {% endfor %}\n",
        "{% if false %}\n",
        "# dropped with its block\n",
        "dropped = 1\n",
        "{% endif %}\n",
        "{% for i in [1, 2] %}\n",
        "# loop note\n",
        "n{{ i }} = \"#not a comment\"\n",
        "{% endfor %}\n",
        "[t]\n",
        "key = '{{ vars.a }}'\n",
    );
    let report = text(source);
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let rendered = only_root(&report);
    assert!(rendered.starts_with("# header {{ vars.missing }} {% if false %}\n"));
    assert!(rendered.contains("a = \"x\" # trailing {% endfor %}\n"));
    assert!(!rendered.contains("dropped"));
    assert_eq!(rendered.matches("# loop note").count(), 2);
    assert!(rendered.contains("n2 = \"#not a comment\""));
    assert!(rendered.contains("key = 'x'"));
    let merged = &report.rendered.merged.config;
    assert_eq!(merged["t"]["key"].as_str(), Some("x"));
    assert_eq!(merged["vars"]["n1"].as_str(), Some("#not a comment"));
}

#[test]
fn comments_are_stripped_by_default() {
    let report = report(
        ConfigSource::string("root", "# note {{ nope }}\na = 1 # tail\n"),
        &LoadOptions::new(),
    );
    assert_eq!(only_root(&report), "\na = 1 \n");
}

#[test]
fn comments_preserved_with_deferred_tags_and_crlf() {
    let report = text("# c\r\nk = '{{ group }}' # t\r\n");
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    assert_eq!(only_root(&report), "# c\r\nk = '{{ group }}' # t\r\n");
}

#[test]
fn source_spans_index_the_original_text_when_comments_are_preserved() {
    let source = "# one\n# two {{ x }}\ninclude = 42 # why\n";
    let report = text(source);
    let diagnostic = &report.diagnostics[0];
    assert!(matches!(diagnostic.kind, DiagnosticKind::InvalidInclude(_)));
    assert_eq!(diagnostic.location.stage, SourceStage::Source);
    assert_eq!(diagnostic.location.line, Some(3));
    assert_eq!(&source[diagnostic.location.span.clone().unwrap()], "42");
}

#[test]
fn invalid_rendered_toml_reports_spans_in_the_returned_text() {
    let report =
        text("# lead\n[vars]\na = \"v\"\n[t]\nk = '{{ group ~ vars.a }}' # note\nbad = ???\n");
    assert!(report.error.is_some());
    let diagnostic = report.diagnostics.last().unwrap();
    assert!(matches!(diagnostic.kind, DiagnosticKind::RenderedToml(_)));
    assert_eq!(diagnostic.location.stage, SourceStage::Rendered);
    let rendered = only_root(&report);
    assert!(rendered.contains("# lead") && rendered.contains("# note"));
    let span = diagnostic.location.span.clone().unwrap();
    assert!(
        rendered[span.start..].starts_with('?'),
        "{:?}",
        &rendered[span]
    );
    assert_eq!(
        diagnostic.location.line,
        Some(rendered[..span.start].matches('\n').count() + 1)
    );
}

// ---- tolerant vars -----------------------------------------------------

#[test]
fn malformed_vars_assignments_keep_valid_vars_and_report_precisely() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.toml"), "[vars]\ninherited = 'from-a'\n").unwrap();
    let source = concat!(
        "include = ['a.toml'] # note\n",
        "[vars]\n",
        "ok = 'fine'\n",
        "broken = ???\n",
        "{% if true %}\n",
        "[vars.nested]\n",
        "cond = 'yes'\n",
        "{% endif %}\n",
        "[t]\n",
        "v = '{{ vars.inherited }}-{{ vars.ok }}-{{ vars.nested.cond }}'\n",
    );
    let path = dir.path().join("root.toml");
    fs::write(&path, source).unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(report.error.is_some());
    let rendered = only_root(&report);
    assert!(rendered.contains("v = 'from-a-fine-yes'"), "{rendered}");
    assert!(rendered.contains("broken = ???"));

    let kinds: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| (&d.kind, d.recovered))
        .collect();
    assert_eq!(kinds.len(), 2, "{kinds:?}");
    let (tolerated, rendered_failure) = (&report.diagnostics[0], &report.diagnostics[1]);
    assert!(matches!(tolerated.kind, DiagnosticKind::SourceToml(_)));
    assert!(tolerated.recovered);
    assert_eq!(tolerated.location.stage, SourceStage::Source);
    assert_eq!(tolerated.location.line, Some(4));
    assert!(source[tolerated.location.span.clone().unwrap()].starts_with("broken = ???"));
    assert!(matches!(
        rendered_failure.kind,
        DiagnosticKind::RenderedToml(_)
    ));
    assert!(!rendered_failure.recovered);
    // An invalid document never becomes a merged result.
    assert!(!report.rendered.merged.config.contains_key("t"));
    assert_eq!(
        report.rendered.merged.vars["inherited"].as_str(),
        Some("from-a")
    );
    assert!(!report.rendered.merged.vars.contains_key("ok"));
}

#[test]
fn typed_dependencies_are_recomputed_until_consistent() {
    let report = text(concat!(
        "[vars]\nbase = 1\nitems = [{{ vars.base }}]\n",
        "count = {{ vars.items | length }}\n",
        "[t]\ncount = {{ vars.count }}\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let merged = &report.rendered.merged;
    assert_eq!(merged.vars["count"].as_integer(), Some(1));
    assert_eq!(merged.config["t"]["count"].as_integer(), Some(1));
}

#[test]
fn unterminated_array_does_not_hide_following_vars() {
    let report = text("[vars]\nbroken = [\nok = 'fine'\n[t]\nv = '{{ vars.ok }}'\n");
    assert!(report.error.is_some());
    assert!(only_root(&report).contains("v = 'fine'"));
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.recovered && matches!(d.kind, DiagnosticKind::SourceToml(_)))
    );
}

#[test]
fn unterminated_inline_table_does_not_hide_following_vars() {
    let report = text("[vars]\nbroken = {\nok = 'fine'\n[t]\nv = '{{ vars.ok }}'\n");
    assert!(report.error.is_some());
    assert!(only_root(&report).contains("v = 'fine'"));
    let diagnostic = report.diagnostics.iter().find(|d| d.recovered).unwrap();
    assert!(matches!(diagnostic.kind, DiagnosticKind::SourceToml(_)));
    assert_eq!(diagnostic.location.line, Some(2));
}

#[test]
fn expanded_include_keeps_original_vars_diagnostic_offsets() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.toml"), "a = 1\n").unwrap();
    let source = "include = ['{{ env.HOME | replace(from=\"/h\", to=\"a.toml\") }}']\n[vars]\nbroken = ???\n";
    let path = dir.path().join("root.toml");
    fs::write(&path, source).unwrap();
    let report = report(ConfigSource::path(&path), &options());
    let diagnostic = report.diagnostics.iter().find(|d| d.recovered).unwrap();
    assert_eq!(diagnostic.location.line, Some(3));
    assert_eq!(
        &source[diagnostic.location.span.clone().unwrap()],
        "broken = ???"
    );
}

#[test]
fn assignments_invalid_only_before_rendering_are_not_diagnosed() {
    let report = text(concat!(
        "[vars]\n",
        "base = 8000\n",
        "port = {{ vars.base + 1 }}\n",
        "name = {% if true %}\"on\"{% else %}\"off\"{% endif %}\n",
        "list = [1, {{ vars.base }}]\n",
        "[server]\n",
        "port = {{ vars.port }}\n",
        "label = '{{ vars.name }}'\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let merged = &report.rendered.merged;
    assert_eq!(merged.config["server"]["port"].as_integer(), Some(8001));
    assert_eq!(merged.config["server"]["label"].as_str(), Some("on"));
    assert_eq!(merged.vars["port"].as_integer(), Some(8001));
    assert_eq!(merged.vars["list"].as_array().unwrap().len(), 2);
}

#[test]
fn conditional_declarations_supply_load_time_bindings() {
    let report = text(concat!(
        "{% if true %}\n[vars]\ncmd = 'echo'\n{% else %}\n[vars]\ncmd = 'wrong'\n{% endif %}\n",
        "[t]\nc = '{{ vars.cmd | default(value=\"fallback\") }}'\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    assert_eq!(
        report.rendered.merged.config["t"]["c"].as_str(),
        Some("echo")
    );
}

#[test]
fn typed_condition_selects_same_branch_as_document_render() {
    let report = text(
        "[vars]\nenabled = {{ false }}\n{% if vars.enabled %}\nmode = 'on'\n{% else %}\nmode = 'off'\n{% endif %}\n[t]\nmode = '{{ vars.mode }}'\n",
    );
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let merged = &report.rendered.merged;
    assert_eq!(merged.vars["mode"].as_str(), Some("off"));
    assert_eq!(merged.config["t"]["mode"].as_str(), Some("off"));
}

#[test]
fn typed_array_table_values_keep_their_own_indices() {
    let report = text(
        "[[vars.items]]\nn = [{{ 1 }}]\n[[vars.items]]\nn = [{{ 2 }}, 3]\n[[vars.items]]\nn = '[4]'\n[t]\nfirst = {{ vars.items[0].n | length }}\nsecond = {{ vars.items[1].n | length }}\nthird = {{ vars.items[2].n | length }}\n",
    );
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let t = &report.rendered.merged.config["t"];
    assert_eq!(t["first"].as_integer(), Some(1));
    assert_eq!(t["second"].as_integer(), Some(2));
    assert_eq!(t["third"].as_integer(), Some(3));
}

#[test]
fn tolerant_extraction_handles_multiline_values_headers_and_dotted_keys() {
    let report = text(concat!(
        "[vars]\n",
        "dotted.root = 'r'\n",
        "text = \"\"\"\nline {{ vars.dotted.root }}\n[not a header]\n\"\"\"\n",
        "arr = [\n  'a',\n  'b',\n]\n",
        "inline = { k = 'v' }\n",
        "settings = {\n  port = 8000,\n  enabled = true\n}\n",
        "nested = [{\n  port = 9000\n}]\n",
        "[[vars.items]]\nn = 1\n[[vars.items]]\nn = 2\n",
        "[other]\nroot = '{{ vars.dotted.root }}'\nlast = '{{ vars.items | length }}'\n",
        "port = {{ vars.settings.port }}\nnested_port = {{ vars.nested[0].port }}\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let config = &report.rendered.merged.config;
    assert_eq!(config["other"]["root"].as_str(), Some("r"));
    assert_eq!(config["other"]["last"].as_str(), Some("2"));
    assert_eq!(config["other"]["port"].as_integer(), Some(8000));
    assert_eq!(config["other"]["nested_port"].as_integer(), Some(9000));
    assert_eq!(
        config["vars"]["text"].as_str(),
        Some("line r\n[not a header]\n")
    );
}

#[test]
fn tolerance_is_opt_in() {
    let source = ConfigSource::string(
        "root",
        "[vars]\nok = 'x'\nbad = ???\n[t]\nv = '{{ vars.ok }}'\n",
    );
    let report = report(source, &LoadOptions::new());
    assert!(report.error.is_some());
}

#[test]
fn inherited_vars_render_a_source_whose_vars_are_malformed() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.toml"), "[vars]\ncmd = 'echo'\n").unwrap();
    let path = dir.path().join("root.toml");
    fs::write(
        &path,
        "include = ['a.toml'] {# local #}\n[vars]\nx = [\n[t]\ncommand = '{{ vars.cmd }}'\nlisten = '{{ group ~ vars.cmd }}'\n",
    )
    .unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(report.error.is_some());
    let rendered = only_root(&report);
    assert!(rendered.contains("command = 'echo'"), "{rendered}");
    assert!(rendered.contains("{{ group ~ vars.cmd }}"), "{rendered}");
    assert_eq!(report.rendered.sources.len(), 2);
}

// ---- binding capture ---------------------------------------------------

#[test]
fn deferred_expressions_keep_the_bindings_of_their_source() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("a.toml"),
        "[vars]\nsuffix = 'a-local'\n[t]\nl = '{{ group ~ vars.suffix }}'\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("b.toml"),
        "[vars]\nother = 'b'\n[t]\nl2 = \"{{ group ~ vars.suffix | default(value='none') }}\"\n",
    )
    .unwrap();
    let path = dir.path().join("root.toml");
    fs::write(
        &path,
        "include = ['a.toml', 'b.toml']\n[vars]\nsuffix = 'root'\n",
    )
    .unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let merged = &report.rendered.merged;
    assert_eq!(merged.vars["suffix"].as_str(), Some("root"));
    let t = &merged.config["t"];
    // Sibling isolation: b.toml never saw a.toml's `suffix`.
    assert_eq!(
        dispatch(t["l"].as_str().unwrap(), &merged.vars),
        "g-a-local"
    );
    assert_eq!(dispatch(t["l2"].as_str().unwrap(), &merged.vars), "g-none");
    // Only the named attribute is captured.
    assert!(!t["l"].as_str().unwrap().contains("other"));
}

#[test]
fn tera_locals_loop_variables_and_env_are_captured() {
    let report = text(concat!(
        "{% set suffix = 'loc\"al\\\\' %}\n",
        "[t]\n",
        "a = '{{ group ~ suffix }}'\n",
        "b = '{{ group ~ env.HOME }}'\n",
        "{% for n in ['one', 'two'] %}\n",
        "l{{ loop.index }} = '{{ group ~ n ~ loop.index }}'\n",
        "{% endfor %}\n",
        "plain = '{{ group }}'\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let vars = toml::Table::new();
    let t = &report.rendered.merged.config["t"];
    assert_eq!(dispatch(t["a"].as_str().unwrap(), &vars), "g-loc\"al\\");
    assert_eq!(dispatch(t["b"].as_str().unwrap(), &vars), "g-/h");
    assert_eq!(dispatch(t["l1"].as_str().unwrap(), &vars), "g-one1");
    assert_eq!(dispatch(t["l2"].as_str().unwrap(), &vars), "g-two2");
    assert_eq!(t["plain"].as_str(), Some("{{ group }}"));
    let rendered = only_root(&report);
    assert!(rendered.contains("{{ group }}"));
}

#[test]
fn deferred_expression_captures_shadowed_runtime_name() {
    let report = text("{% set rule = 'local' %}\n[t]\na = '{{ group ~ rule }}'\n");
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let mut ctx = Context::new();
    ctx.insert("group", "g-");
    ctx.insert("rule", "late");
    let template = report.rendered.merged.config["t"]["a"].as_str().unwrap();
    assert_eq!(Engine::new().render(template, &ctx).unwrap(), "g-local");
}

#[test]
fn deferred_expression_distinguishes_null_from_missing() {
    let report = text(concat!(
        "{% set x = none %}\n",
        "{% set m = {\"value\": none} %}\n",
        "[t]\n",
        "a = '{{ group ~ (\"yes\" if x == none else \"no\") }}'\n",
        "b = '{{ group ~ (\"yes\" if m.value == none and m.missing is undefined else \"no\") }}'\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let t = &report.rendered.merged.config["t"];
    for key in ["a", "b"] {
        assert_eq!(
            dispatch(t[key].as_str().unwrap(), &toml::Table::new()),
            "g-yes"
        );
    }
}

#[test]
fn captured_expressions_do_not_borrow_what_their_source_lacked() {
    let report = text(concat!(
        "[t]\n",
        "a = '{{ group ~ vars.nope | default(value=\"d\") }}'\n",
        "b = '{{ group ~ dispatch_only }}'\n",
    ));
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    let t = &report.rendered.merged.config["t"];
    let mut vars = toml::Table::new();
    assert_eq!(dispatch(t["a"].as_str().unwrap(), &vars), "g-d");
    // The source never defined `vars.nope`; a later `vars` cannot supply it.
    vars.insert("nope".into(), toml::Value::String("late".into()));
    assert_eq!(dispatch(t["a"].as_str().unwrap(), &vars), "g-d");
    // A name no source knows is left to the dispatch context.
    let mut ctx = Context::new();
    ctx.insert("group", "g-");
    ctx.insert("dispatch_only", "now");
    assert_eq!(
        Engine::new()
            .render(t["b"].as_str().unwrap(), &ctx)
            .unwrap(),
        "g-now"
    );
}

#[test]
fn local_bindings_are_rejected_without_capture() {
    let source = "{% set s = 'x' %}\n[t]\na = '{{ group ~ s }}'\n";
    let opts = LoadOptions::new().defer("group");
    let report = report(ConfigSource::string("root", source), &opts);
    let message = report.error.unwrap().to_string();
    assert!(message.contains("load-time local"), "{message}");
}

#[test]
fn mixed_expressions_are_verbatim_without_capture() {
    let source = "[vars]\ns = 'x'\n[t]\na = '{{ group ~ vars.s }}'\n";
    let opts = LoadOptions::new().defer("group");
    let report = report(ConfigSource::string("root", source), &opts);
    assert_eq!(
        report.rendered.merged.config["t"]["a"].as_str(),
        Some("{{ group ~ vars.s }}")
    );
}

#[test]
fn new_options_require_per_source_mode() {
    use teravars::RenderMode;
    for options in [
        LoadOptions::new().preserve_comments(true),
        LoadOptions::new().tolerant_vars(true),
        LoadOptions::new().capture_bindings(true),
    ] {
        let options = options.with_render_mode(RenderMode::MergeBeforeRender);
        let report = report(ConfigSource::string("root", "a = 1\n"), &options);
        assert!(report.error.is_some());
    }
}

// ---- include resolution ------------------------------------------------

#[test]
fn home_include_never_falls_back_to_a_config_relative_tilde_directory() {
    let dir = TempDir::new().unwrap();
    let home = dirs::home_dir().unwrap();
    let unique = format!("teravars-missing-{}.toml", std::process::id());
    assert!(!home.join(&unique).exists());
    fs::create_dir(dir.path().join("~")).unwrap();
    fs::write(dir.path().join("~").join(&unique), "[t]\nwrong = true\n").unwrap();
    let path = dir.path().join("root.toml");
    fs::write(&path, format!("include = ['~/{unique}']\n")).unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(report.error.is_some());
    assert!(report.rendered.merged.config.is_empty());
    let message = report.error.unwrap().to_string();
    assert!(!message.contains("wrong"), "{message}");
}

#[cfg(windows)]
#[test]
fn backslash_home_include_resolves_against_home_on_windows() {
    let dir = tempfile::TempDir::new_in(dirs::home_dir().unwrap()).unwrap();
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    fs::write(dir.path().join("leaf.toml"), "[vars]\nv = 'home'\n").unwrap();
    let root = format!("include = ['~\\{name}\\leaf.toml']\nk = '{{{{ vars.v }}}}'\n");
    let report = report(ConfigSource::string("root", &root), &options());
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    assert_eq!(report.rendered.merged.config["k"].as_str(), Some("home"));
}

#[test]
fn comments_and_tera_comments_on_include_lines() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.toml"), "[t]\na = 1\n").unwrap();
    fs::write(dir.path().join("b.toml"), "[t]\nb = 2\n").unwrap();
    let path = dir.path().join("root.toml");
    fs::write(
        &path,
        "include = [\n  {# é 日本語 #} '{{ env.HOME | replace(from=\"/h\", to=\"a.toml\") }}', # first\n  'b.toml' {# second #}\n] # all\n",
    )
    .unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(report.error.is_none(), "{:?}", report.diagnostics);
    assert_eq!(
        report.rendered.merged.config["t"]["b"].as_integer(),
        Some(2)
    );
    assert!(only_root(&report).contains("# all"));
    assert!(only_root(&report).contains("# first"));
}

#[test]
fn hard_link_duplicates_and_cycles_are_rejected() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.toml"), "[t]\na = 1\n").unwrap();
    fs::hard_link(dir.path().join("a.toml"), dir.path().join("b.toml")).unwrap();
    let path = dir.path().join("root.toml");
    fs::write(&path, "include = ['a.toml', 'b.toml']\n").unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(matches!(
        report.error,
        Some(teravars::Error::IncludeCycle { .. })
    ));

    fs::write(dir.path().join("a.toml"), "include = ['root.toml']\n").unwrap();
    fs::hard_link(&path, dir.path().join("alias.toml")).unwrap();
    fs::write(&path, "include = ['a.toml']\n").unwrap();
    let report = self::report(
        ConfigSource::path(dir.path().join("alias.toml")),
        &options(),
    );
    assert!(matches!(
        report.error,
        Some(teravars::Error::IncludeCycle { .. })
    ));
}

#[test]
fn nested_diagnostics_carry_include_ancestry_in_original_coordinates() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("mid.toml"),
        "# m\ninclude = ['leaf.toml'] # to leaf\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("leaf.toml"),
        "# l\n[vars]\nx = ???\n[t]\nk = ???\n",
    )
    .unwrap();
    let path = dir.path().join("root.toml");
    fs::write(&path, "# r\ninclude = ['mid.toml']\n").unwrap();
    let report = report(ConfigSource::path(&path), &options());
    assert!(report.error.is_some());
    let leaf = report
        .diagnostics
        .iter()
        .find(|d| matches!(d.kind, DiagnosticKind::RenderedToml(_)))
        .unwrap();
    assert_eq!(leaf.included_from.len(), 2);
    assert_eq!(leaf.included_from[0].source.as_path(), Some(path.as_path()));
    assert_eq!(leaf.included_from[0].line, Some(2));
    assert_eq!(leaf.included_from[1].line, Some(2));
    let tolerated = &report.diagnostics[0];
    assert!(matches!(tolerated.kind, DiagnosticKind::SourceToml(_)));
    assert_eq!(tolerated.location.line, Some(3));
    assert_eq!(tolerated.included_from.len(), 2);
}
