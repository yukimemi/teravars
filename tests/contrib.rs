use teravars::{Context, Engine};

fn check(enabled: bool, template: &str, expected: &str, helper: &str) {
    let mut ctx = Context::new();
    ctx.insert("args", &"a/b?x=日本語 &+%#");
    for mut engine in [Engine::new(), Engine::default()] {
        let result = engine.render(template, &ctx);
        if enabled {
            assert_eq!(result.unwrap(), expected, "{template}");
        } else {
            assert_missing(result, helper);
        }
    }
    assert_missing(Engine::new_minimal().render(template, &ctx), helper);
}

fn assert_missing(result: teravars::Result<String>, helper: &str) {
    let error = result.unwrap_err().to_string();
    assert!(
        ["filter", "function", "test"]
            .iter()
            .any(|kind| error.contains(&format!("Unknown {kind} `{helper}`"))),
        "{error}"
    );
}

#[test]
fn date() {
    let enabled = cfg!(feature = "date");
    check(
        enabled,
        r#"{{ "2024-01-01T18:30:00Z" | date(format="%Y-%m-%d %H:%M", timezone="Asia/Tokyo") }}"#,
        "2024-01-02 03:30",
        "date",
    );
    check(
        enabled,
        r#"{% if "2024-01-01" is before(other="2024-01-02") %}yes{% endif %}"#,
        "yes",
        "before",
    );
    check(
        enabled,
        r#"{% if "2024-01-02" is after(other="2024-01-01") %}yes{% endif %}"#,
        "yes",
        "after",
    );
    let template = r#"{{ now() | date(format="%Y-%m-%d") }}"#;
    let result = Engine::new().render(template, &Context::new());
    if enabled {
        let value = result.unwrap();
        assert_eq!(value.len(), 10);
        assert!(value.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 {
            b == b'-'
        } else {
            b.is_ascii_digit()
        }));
    } else {
        assert!(result.is_err());
    }
    check(enabled, r#"{% if now() %}yes{% endif %}"#, "yes", "now");
}

#[test]
fn urlencode() {
    let enabled = cfg!(feature = "urlencode");
    check(
        enabled,
        "{{ args | urlencode }}",
        "a/b%3Fx%3D%E6%97%A5%E6%9C%AC%E8%AA%9E%20%26%2B%25%23",
        "urlencode",
    );
    check(
        enabled,
        "{{ args | urlencode_strict }}",
        "a%2Fb%3Fx%3D%E6%97%A5%E6%9C%AC%E8%AA%9E%20%26%2B%25%23",
        "urlencode_strict",
    );
}

#[test]
fn regex() {
    let enabled = cfg!(feature = "regex");
    check(
        enabled,
        r#"{{ "<b>hello</b>" | striptags }}"#,
        "hello",
        "striptags",
    );
    check(
        enabled,
        r#"{{ "<b> <i>hello</i> </b>" | spaceless }}"#,
        "<b><i>hello</i></b>",
        "spaceless",
    );
    check(
        enabled,
        r#"{{ "a123b" | regex_replace(pattern="[0-9]+", rep="-") }}"#,
        "a-b",
        "regex_replace",
    );
    check(
        enabled,
        r#"{% if "hello" is matching(pat="^he") %}yes{% endif %}"#,
        "yes",
        "matching",
    );
}

#[test]
fn base64() {
    let enabled = cfg!(feature = "base64");
    check(
        enabled,
        r#"{{ "hello" | b64_encode }}"#,
        "aGVsbG8=",
        "b64_encode",
    );
    check(
        enabled,
        r#"{{ "aGVsbG8=" | b64_decode }}"#,
        "hello",
        "b64_decode",
    );
}

#[test]
fn json() {
    check(
        cfg!(feature = "json"),
        "{{ [1, 2] | json_encode }}",
        "[1,2]",
        "json_encode",
    );
}

#[test]
fn rand() {
    let enabled = cfg!(feature = "rand");
    check(
        enabled,
        "{{ get_random(start=7, end=8) }}",
        "7",
        "get_random",
    );
    check(
        enabled,
        "{{ [3, 1, 2] | shuffle | sort | join(sep=',') }}",
        "1,2,3",
        "shuffle",
    );
}

#[test]
fn slug() {
    check(
        cfg!(feature = "slug"),
        "{{ 'Hello World!' | slug }}",
        "hello-world",
        "slug",
    );
}

#[test]
fn format() {
    check(
        cfg!(feature = "format"),
        "{{ 42 | format(spec='05') }}",
        "00042",
        "format",
    );
}

#[test]
fn filesize_format() {
    check(
        cfg!(feature = "filesize_format"),
        "{{ 1024 | filesize_format }}",
        "1 KiB",
        "filesize_format",
    );
}

#[test]
fn independent_helpers() {
    check(
        cfg!(feature = "std-helpers"),
        "{{ is_windows() }}",
        if cfg!(windows) { "true" } else { "false" },
        "is_windows",
    );
    #[cfg(any(windows, unix))]
    {
        let (template, helper) = if cfg!(windows) {
            ("{{ ps(script='Write-Output hello') }}", "ps")
        } else {
            ("{{ bash(script='printf hello') }}", "bash")
        };
        check(cfg!(feature = "shell"), template, "hello", helper);
    }
}
