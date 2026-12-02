#![cfg(feature = "merge")]

use std::fs;
use tempfile::TempDir;
use teravars::{
    ConfigSource, Context, DiagnosticKind, Engine, Error, LoadOptions, VarsScope,
    load_merged_rendered, load_merged_report, load_merged_with,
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
fn hard_link_duplicate_is_rejected() {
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
    use teravars::{MergePolicy, RenderMode};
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
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::SourceToml(_)
    ));
    assert_eq!(
        report.rendered.merged.config["command"].as_str(),
        Some("nvim")
    );
}
