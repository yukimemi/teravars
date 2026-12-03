#![cfg(feature = "merge")]

use std::fs;

use teravars::{
    ConfigSource, Context, DiscoveryErrors, DiscoveryFileType, DiscoveryMatch, DiscoveryOptions,
    DiscoveryOrder, Engine, LoadOptions, MergePolicy, RenderMode, discover_config_files,
    discover_config_files_with, load_merged_sources_with,
};

fn shun_options() -> LoadOptions {
    ["apps", "scan_dirs", "overrides"]
        .into_iter()
        .fold(
            LoadOptions::new()
                .default_merge_policy(MergePolicy::Replace)
                .with_render_mode(RenderMode::MergeBeforeRender)
                .preserve_unresolved(true)
                .defer("args")
                .defer("args_list")
                .defer_prefix("file_")
                .defer_function("now"),
            |options, key| options.merge_policy(key, MergePolicy::AppendArray),
        )
        .merge_policy("vars", MergePolicy::ShallowTable)
        .merge_policy("keybindings", MergePolicy::ShallowTable)
        .merge_policy("theme", MergePolicy::ShallowTable)
        .merge_policy("log", MergePolicy::ShallowTable)
}

#[test]
fn unresolved_preservation_is_independent_of_runtime_deferral() {
    let source = ConfigSource::string(
        "root",
        "unknown = '{{ missing }}'\nknown = '{{ vars.name }}'\nruntime = '{{ args_list.0 }}'\n[vars]\nname = 'ok'\n",
    );
    let options = LoadOptions::new()
        .with_render_mode(RenderMode::MergeBeforeRender)
        .defer("args_list");
    let deferred_only = load_merged_sources_with(
        [ConfigSource::string(
            "runtime",
            "value = '{{ args_list.0 }}'\n",
        )],
        &mut Engine::new(),
        &Context::new(),
        &options,
    )
    .unwrap();
    assert_eq!(
        deferred_only.config["value"].as_str(),
        Some("{{ args_list.0 }}")
    );
    let strict = load_merged_sources_with(
        [source.clone()],
        &mut Engine::new(),
        &Context::new(),
        &options,
    );
    assert!(matches!(strict, Err(teravars::Error::Render(_))));
    let kept = load_merged_sources_with(
        [source],
        &mut Engine::new(),
        &Context::new(),
        &options.preserve_unresolved(true),
    )
    .unwrap();
    assert_eq!(kept.config["unknown"].as_str(), Some("{{ missing }}"));
    assert_eq!(kept.config["known"].as_str(), Some("ok"));
    assert_eq!(kept.config["runtime"].as_str(), Some("{{ args_list.0 }}"));
}

#[test]
fn key_specific_merge_replaces_nested_values_but_appends_selected_arrays() {
    let base = r#"
custom_array = [1, 2]
scan_dirs = ["/base"]
overrides = ["base"]
[theme]
preset = "nord"
nested = { a = 1, b = 2 }
colors = [1, 2]
[custom_table]
preserve = true
[[apps]]
name = "Base"
"#;
    let local = r#"
custom_array = [3]
scan_dirs = ["/local"]
overrides = ["local"]
[theme]
nested = { b = 20 }
colors = [3]
[custom_table]
replace = true
[[apps]]
name = "Local"
"#;
    let mut engine = Engine::new();
    let ctx = Context::new();
    let merged = load_merged_sources_with(
        [
            ConfigSource::string("base", base),
            ConfigSource::string("local", local),
        ],
        &mut engine,
        &ctx,
        &shun_options(),
    )
    .unwrap();
    let c = merged.config;
    assert_eq!(c["apps"][0]["name"].as_str(), Some("Base"));
    assert_eq!(c["apps"][1]["name"].as_str(), Some("Local"));
    assert_eq!(c["scan_dirs"][1].as_str(), Some("/local"));
    assert_eq!(c["overrides"][1].as_str(), Some("local"));
    assert_eq!(c["custom_array"].as_array().unwrap().len(), 1);
    assert!(
        !c["custom_table"]
            .as_table()
            .unwrap()
            .contains_key("preserve")
    );
    assert_eq!(c["theme"]["preset"].as_str(), Some("nord"));
    assert!(!c["theme"]["nested"].as_table().unwrap().contains_key("a"));
    assert_eq!(c["theme"]["nested"]["b"].as_integer(), Some(20));
    assert_eq!(c["theme"]["colors"].as_array().unwrap().len(), 1);

    let merged = load_merged_sources_with(
        [
            ConfigSource::string("base", "[apps]\na = 1\n[theme]\na = 1"),
            ConfigSource::string("local", "theme = true\n[apps]\nb = 2"),
        ],
        &mut engine,
        &ctx,
        &shun_options(),
    )
    .unwrap();
    assert!(!merged.config["apps"].as_table().unwrap().contains_key("a"));
    assert_eq!(merged.config["theme"].as_bool(), Some(true));
    assert_eq!(merged.config["apps"]["b"].as_integer(), Some(2));

    let merged = load_merged_sources_with(
        [
            ConfigSource::string("base", base),
            ConfigSource::string("local", local),
        ],
        &mut engine,
        &ctx,
        &LoadOptions::new(),
    )
    .unwrap();
    assert_eq!(merged.config["theme"]["nested"]["a"].as_integer(), Some(1));
    assert_eq!(
        merged.config["theme"]["colors"].as_array().unwrap().len(),
        3
    );
    assert_eq!(merged.config["custom_array"].as_array().unwrap().len(), 3);
}

#[test]
fn merge_before_render_uses_final_vars_preserving_raw_and_runtime_templates() {
    let base = r#"
[vars]
bin_dir = "/base"
greeting = "hello"
message = "{{ vars.greeting }} world"
[[apps]]
name = "{{ vars.greeting }} Mixed"
path = "{{ vars.bin_dir }}/tool.exe"
unknown = "{{ unknown_var }}/tool"
launch = "{{ vars.bin_dir }}/{{ args }}"
message = "{{ vars.message }}"
hotkey = '{% if os == "windows" %}F12{% else %}F13{% endif %}'
args = [
    "{{ args_list.0 }}",
    "{{ args_list.1 | default(value='HEAD') }}",
    "{% if args %}--fixed-strings{% endif %}",
    '~/memo/{{ now() | date(format="%Y%m%d") }}-{{ args }}.md',
    '{{ now() }}',
]
[[overrides]]
args = ["{{ file_path }}", "{{ file_stem }}.csv"]
"#;
    let local = r#"
[vars]
bin_dir = 'C:\Users\me\bin'
greeting = "local"
"#;
    let mut engine = Engine::new();
    // Make accidental load-time evaluation observable even when all runtime
    // bindings happen to be present in the caller's context.
    engine.register_function("now", |_: teravars::Kwargs, _: &teravars::State| {
        Ok::<_, teravars::TeraError>(teravars::Value::from("LOAD TIME"))
    });
    let mut ctx = Context::new();
    ctx.insert("os", "windows");
    ctx.insert("args", "main");
    ctx.insert("args_list", &vec!["main"]);
    ctx.insert("file_path", "/docs/report.xlsx");
    ctx.insert("file_stem", "report");
    let merged = load_merged_sources_with(
        [
            ConfigSource::string("base", base),
            ConfigSource::string("local", local),
        ],
        &mut engine,
        &ctx,
        &shun_options(),
    )
    .unwrap();
    let c = merged.config;
    assert_eq!(c["apps"][0]["name"].as_str(), Some("local Mixed"));
    assert_eq!(
        c["apps"][0]["path"].as_str(),
        Some(r"C:\Users\me\bin/tool.exe")
    );
    assert_eq!(
        c["apps"][0]["unknown"].as_str(),
        Some("{{ unknown_var }}/tool")
    );
    assert_eq!(c["apps"][0]["hotkey"].as_str(), Some("F12"));
    assert_eq!(
        c["vars"]["message"].as_str(),
        Some("{{ vars.greeting }} world")
    );
    assert_eq!(
        c["apps"][0]["message"].as_str(),
        Some("{{ vars.greeting }} world")
    );
    assert_eq!(merged.vars["message"].as_str(), Some("local world"));
    let launch = c["apps"][0]["launch"].as_str().unwrap();
    assert_eq!(launch, "{{ vars.bin_dir }}/{{ args }}");
    let a = c["apps"][0]["args"].as_array().unwrap();
    let preserved: Vec<_> = a.iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(
        preserved,
        [
            "{{ args_list.0 }}",
            "{{ args_list.1 | default(value='HEAD') }}",
            "{% if args %}--fixed-strings{% endif %}",
            r#"~/memo/{{ now() | date(format="%Y%m%d") }}-{{ args }}.md"#,
            "{{ now() }}",
        ]
    );
    assert_eq!(
        c["overrides"][0]["args"][0].as_str(),
        Some("{{ file_path }}")
    );
    assert_eq!(
        c["overrides"][0]["args"][1].as_str(),
        Some("{{ file_stem }}.csv")
    );
    ctx.insert("vars", &c["vars"]);
    assert_eq!(
        engine.render(launch, &ctx).unwrap(),
        r"C:\Users\me\bin/main"
    );
    assert_eq!(
        engine.render(preserved[2], &ctx).unwrap(),
        "--fixed-strings"
    );
}

fn names(paths: Vec<std::path::PathBuf>) -> Vec<String> {
    paths
        .into_iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn discovery_can_list_all_extras_or_use_base_first_local_last() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "config.toml",
        "config..toml",
        "config.a.toml",
        "config.local.toml",
        "config.z.toml",
        "other.toml",
    ] {
        fs::write(dir.path().join(name), "").unwrap();
    }
    fs::create_dir(dir.path().join("config.dir.toml")).unwrap();
    assert_eq!(
        names(discover_config_files(dir.path()).unwrap()),
        [
            "config.toml",
            "config.a.toml",
            "config.z.toml",
            "config.local.toml"
        ]
    );
    let mut options = DiscoveryOptions {
        matching: DiscoveryMatch::ExtrasOnly,
        allow_empty_extra: true,
        order: DiscoveryOrder::Alphabetical,
        file_type: DiscoveryFileType::AnyEntry,
        errors: DiscoveryErrors::Ignore,
    };
    assert_eq!(
        names(discover_config_files_with(dir.path(), &options).unwrap()),
        [
            "config..toml",
            "config.a.toml",
            "config.dir.toml",
            "config.local.toml",
            "config.z.toml",
        ]
    );
    options.matching = DiscoveryMatch::BaseAndExtras;
    options.order = DiscoveryOrder::BaseThenLocalLast;
    assert_eq!(
        names(discover_config_files_with(dir.path(), &options).unwrap()),
        [
            "config.toml",
            "config..toml",
            "config.a.toml",
            "config.dir.toml",
            "config.z.toml",
            "config.local.toml",
        ]
    );
    let missing = dir.path().join("missing");
    assert!(
        discover_config_files_with(&missing, &options)
            .unwrap()
            .is_empty()
    );
    options.errors = DiscoveryErrors::Fail;
    assert!(discover_config_files_with(&missing, &options).is_err());
}

#[cfg(any(unix, windows))]
#[test]
fn discovery_controls_valid_and_dangling_symlinks() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as link;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("other.toml");
    fs::write(&target, "").unwrap();
    fs::write(dir.path().join("config.toml"), "").unwrap();
    match link(&target, dir.path().join("config.good.toml")) {
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(1314) => return,
        result => result.unwrap(),
    }
    link(
        dir.path().join("missing.toml"),
        dir.path().join("config.missing.toml"),
    )
    .unwrap();
    let mut options = DiscoveryOptions::default();
    assert_eq!(
        names(discover_config_files_with(dir.path(), &options).unwrap()),
        ["config.toml", "config.good.toml"]
    );
    options.file_type = DiscoveryFileType::RegularFiles;
    assert_eq!(
        names(discover_config_files_with(dir.path(), &options).unwrap()),
        ["config.toml"]
    );
    options.file_type = DiscoveryFileType::AnyEntry;
    assert_eq!(
        names(discover_config_files_with(dir.path(), &options).unwrap()),
        ["config.toml", "config.good.toml", "config.missing.toml"]
    );
}
