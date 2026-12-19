# teravars

<p align="center">
  <img src="https://raw.githubusercontent.com/yukimemi/teravars/master/assets/logo_with_icon.svg" width="400" alt="teravars logo">
</p>

<p align="center">
  <strong>[Tera] templating + smart `[vars]` handling for self-rendering TOML configs.</strong>
</p>

<p align="center">
  Extracted from the duplicated patterns in <a href="https://github.com/yukimemi/shun">shun</a> / <a href="https://github.com/yukimemi/rvpm">rvpm</a> / <a href="https://github.com/yukimemi/todoke">todoke</a> / <a href="https://github.com/yukimemi/yui">yui</a>.
</p>

---

**Status: 0.2.2 — core + multi-file merge + `include` directive + `hash` / `port_offset` filters + TOML-comment stripping shipped. [renri](https://github.com/yukimemi/renri) and [magi](https://github.com/yukimemi/magi) consume it today; migration of the remaining sibling tools is the next step, see [ROADMAP.md](https://github.com/yukimemi/teravars/blob/main/ROADMAP.md).**

## Quickstart

```rust
use teravars::{Context, Engine, extract_vars, resolve, system_context};

let raw = std::fs::read_to_string("config.toml")?;
let mut engine = Engine::new();              // Tera + standard helpers

let mut vars = extract_vars(&raw)?;          // text-based [vars] carve-out
resolve(&mut vars, &mut engine)?;            // iterate cross-refs to fixpoint

let mut ctx: Context = system_context();     // system.os/arch/user/host
ctx.insert("vars", &vars);

let rendered = engine.render_toml(&raw, &ctx)?;   // comments never rendered
let cfg: MyConfig = toml::from_str(&rendered)?;
```

`resolve` mutates `vars` in place. On non-convergence it returns
`Err(Error::ResolveNotConverged { .. })` while leaving `vars` in its
last partially-resolved state — callers that prefer resilience over
strictness can `if let Err(_)` and continue with what's there.

## Path filters

The default `std-helpers` feature provides four filters for path strings:

| Filter | Result for `nested/sub/archive.tar.gz` |
| --- | --- |
| `path_file_name` | `archive.tar.gz` |
| `path_file_stem` | `archive.tar` |
| `path_extension` | `gz` |
| `path_parent` | `nested/sub` |

For example, `{{ file_path | path_file_stem }}` displays the filename without
its final extension. Extensions have no leading dot, and a dotfile such as
`.gitignore` has no extension. Missing components render as an empty string,
including the parent of a bare filename. The filters follow the host platform's
path rules (for example, `\` is a separator on Windows) and do not access the
filesystem.

## Official Tera contrib helpers

Enable only the groups your application needs, without depending directly on
Tera or [tera-contrib](https://docs.rs/tera-contrib/0.3.0/tera_contrib/):

```toml
teravars = { version = "0.13", features = ["date", "urlencode"] }
```

`Engine::new()` and `Engine::default()` register the enabled helpers before
rendering. `Engine::new_minimal()` always has only Tera's built-ins.
The default feature remains `std-helpers`; `shell` is independent.
Rust 1.86 or newer is required for compatibility with the date group's
ICU dependencies.

Use `contrib` to enable all nine groups:

| Feature | Functions | Filters | Tests |
| --- | --- | --- | --- |
| `date` | `now` | `date` | `before`, `after` |
| `urlencode` | | `urlencode`, `urlencode_strict` | |
| `regex` | | `striptags`, `spaceless`, `regex_replace` | `matching` |
| `base64` | | `b64_encode`, `b64_decode` | |
| `json` | | `json_encode` | |
| `rand` | `get_random` | `shuffle` | |
| `slug` | | `slug` | |
| `format` | | `format` | |
| `filesize_format` | | `filesize_format` | |

For example, templates can use:

```jinja
{{ now() | date(format="%Y-%m-%d") }}
{{ now() | date(format="%Y-%m-%d", timezone="Asia/Tokyo") }}
https://www.google.com/search?q={{ args | urlencode }}
```

The official `urlencode` preserves `/`; `urlencode_strict` encodes it too.
Time-dependent and random helpers are not guaranteed to be stable across
renders; avoid relying on them for fixed-point convergence in `resolve`.

## Comments are inert

A config file's `#` comments are stripped before Tera ever sees them, so a
comment can say anything — including teravars syntax — without affecting the
load:

```toml
# sample: port = "{{ vars.not_defined_yet }}"   # would be a render error
# to disable the block below: {% if false %}    # would be "unexpected end of input"

[vars] # app vars
name = "app"
# disabled = "{{ vars.gone }}"                  # not a var

[server]
url = "https://example.com/#anchor"             # `#` in a string is data
```

This is automatic in [`load_merged`](#multi-file-merge-feature-merge) and in
`Engine::render_toml`. Plain `Engine::render` deliberately does **not** strip
anything — it renders arbitrary text, where `#` carries no meaning. Reach for
`strip_toml_comments` directly if you drive the render yourself.

The scanner is TOML-aware, so a `#` that is not a comment survives: inside
basic / literal strings, inside multi-line `"""` / `'''` strings, and inside
Tera delimiters (`{{ … }}`, `{% … %}`, `{# … #}`). Only the bytes from `#` to
end of line are dropped, so error messages keep pointing at the original line
numbers.

## Multi-file merge (feature `merge`)

```rust
use teravars::{Context, Engine, discover_config_files, load_merged, system_context};

let mut engine = Engine::new();
let files = discover_config_files("/etc/myapp")?;   // config.toml, config.*.toml, config.local.toml
let merged = load_merged(files.iter(), &mut engine, &system_context())?;

let cfg: MyConfig = merged.config.try_into()?;       // deep-merged, rendered, vars-resolved
```

`load_merged` does **per-file Tera rendering** with vars accumulated
from earlier files in scope, then **deep-recursively merges** the
parsed result. Tables merge, arrays append, scalars are overwritten
by later files. Missing files are an error — filter the path list
beforehand if you want skip-on-missing.

`discover_config_files(dir)` returns the file set in the canonical
order: `config.toml` first, alphabetical `config.*.toml` next,
`config.local.toml` last (so the local override always wins).

### `include` directive

Any TOML file processed by `load_merged` may pull in other files:

```toml
# /etc/myapp/config.toml
include = [
  "common.toml",                            # relative to /etc/myapp/
  "{{ system.host }}.toml",                 # Tera-rendered before path resolution
  "{{ system.cwd }}/dev-overrides.toml",    # cwd-relative if you want it
]

[vars]
api_url = "https://api.{{ vars.global_host }}"   # global_host comes from common.toml
```

Semantics:

- Static includes are discovered and loaded **before** rendering the
  declaring file, even if a bare Tera expression elsewhere makes the
  source invalid TOML before rendering. Included vars are available to
  that render, and the declaring file overrides what it includes.
- Declare `include` as a TOML array of strings outside Tera control
  blocks. An invalid declaration returns an error naming the file and
  directive rather than loading only some paths or silently skipping it.
  Statically unreachable `if` arms with literal boolean conditions do not
  affect table ownership. Static headers in guaranteed `if` arms (literal
  `true` after only literal `false` conditions, or the corresponding
  `else`) establish ownership, provided all enclosing blocks are also
  guaranteed `if` arms and a newline separates the header from the
  preceding Tera tag without right whitespace trimming. A preceding
  Tera output expression outside a TOML string, including in an assignment
  value, prevents conditional headers from establishing ownership, because
  its output may open a multiline string. A potentially
  active header, a templated table name, or a Tera expression at the start
  of a statement may make ownership ambiguous until the next definite
  static header. If rendering produces an ambiguous include directive that
  was not loaded, loading fails instead of dropping it.
  If rendering fails before ownership can be checked, the error names the
  ambiguous directive and retains the render failure.
  This also affects previously accepted configurations such as
  `ready = {{ vars.ready }}` followed by `{% if true %}` wrapping a
  `[teravars]` header and then a static `include` assignment. The include
  can no longer supply `vars.ready` in that arrangement. Remove the
  redundant conditional around `[teravars]` to retain the original
  assignment order, or put the conditional header and its include before
  the output expression (in a separate application table).
- Paths are **rendered through Tera** with `system.*` and any
  caller-supplied context in scope, but **not** with `vars` (vars
  haven't accumulated yet at the point includes resolve).
- Relative paths resolve against the **directory of the including
  file**. Use `{{ system.cwd }}` when you want process-cwd-relative.
- Includes can include further files; the loader detects cycles and
  returns `Error::IncludeCycle`.
- The directive itself never appears in the merged result — both
  root `include` and the entire `[teravars]` namespace are stripped
  before merging.
- If both root `include = [...]` and `[teravars] include = [...]`
  are present in the same file, including empty arrays, that's
  `Error::IncludeConflict`.
  Pick one form per file.

Use `[teravars] include = [...]` to keep the directive in the reserved
`teravars` namespace. An `include` key in any other table is ordinary
application config.

### Embedded string sources and rendered output

Use `ConfigSource` with `load_merged_sources` / `load_merged_rendered` to
combine named in-memory strings (such as `include_str!` defaults) and on-disk
files through the exact same loader.

#### Embedded defaults (`todoke` pattern)

```rust
use teravars::{ConfigSource, Engine, load_merged_sources, system_context};

const DEFAULT_CONFIG: &str = include_str!("../defaults.toml");

let mut engine = Engine::new();
let sources = vec![
    ConfigSource::string("<embedded defaults>", DEFAULT_CONFIG),
    ConfigSource::path(user_config_path),
];
let merged = load_merged_sources(sources, &mut engine, &system_context())?;
let cfg: MyConfig = merged.config.try_into()?;
```

A string source's `name` is used only for diagnostics and duplicate detection —
never as a filesystem path. If an embedded string needs relative `include`
paths, pass an explicit absolute base directory with
`ConfigSource::string_with_base_dir(name, content, base_dir)`. Relative
includes from a string source with no `base_dir` fail with a named error
instead of silently resolving against the process working directory; absolute
include paths work either way.

#### Direct deserialization and `config show --rendered`

Use `load_merged_rendered` (or `load_merged_rendered_with` when combining with
`LoadOptions`) to obtain both the merged tables and the actual rendered TOML
text produced during the single render pass — without re-rendering or
re-serializing from the merged `toml::Table`:

```rust
use teravars::{ConfigSource, Engine, load_merged_rendered, system_context};

let mut engine = Engine::new();
let rendered = load_merged_rendered(
    [ConfigSource::path(&config_path)],
    &mut engine,
    &system_context(),
)?;

// General case: preserve settings from every included file and root,
// and exclude reserved directives from the application config.
let cfg: MyConfig = rendered.merged.config.try_into()?;

// `config show --rendered`: inspect each rendered source in load order
// (includes before the declaring root).
for source in &rendered.sources {
    println!("# --- {} ---\n{}", source.id, source.rendered);
}
```

For a consumer that guarantees exactly one root and forbids both the
root `include` key and the reserved `teravars` namespace, deserialize the
actual rendered text instead to retain `toml::from_str` line/column
diagnostics:

```rust
let root_text = rendered.rendered_root().expect("single root");
let cfg: MyConfig = toml::from_str(root_text)?;
```

`rendered_root()` returning `Some` establishes only the single-root
condition. It does **not** establish that the root is directive-free.
Do not use this direct-deserialization pattern as a fallback decision
based solely on `rendered_root()`.

Contract of `RenderedSource::rendered`:

- TOML `#` comments are stripped before rendering while preserving line
  numbers.
- Each source's text reflects what was in scope at the moment it rendered
  (including vars from earlier sources and includes); later sources' overrides
  are not retroactively reflected.
- Unlike `merged.config`, any `include` or `[teravars]` directives present in a
  source remain in its rendered text. When a root uses `include` or the
  reserved `teravars` namespace (even without includes), or when multiple
  roots are loaded, deserialize from `rendered.merged.config`.
- When `LoadOptions` runtime-only deferral is active, deferred tags are
  restored into valid TOML string literals while keeping the original line
  structure intact.

### Runtime-only expressions (todoke / shun)

Use `LoadOptions` with `load_merged_with` when some variables are only
available at execution time. For example, todoke can load its configuration
with:

```rust
use teravars::{LoadOptions, load_merged_with};

let options = LoadOptions::new()
    .defer("group")
    .defer("file_path")
    .defer("cap")
    .defer("passthrough");
let merged = load_merged_with(paths, &mut engine, &load_context, &options)?;
```

For shun, use:

```rust
let options = LoadOptions::new()
    .defer("args")
    .defer("args_list")
    .defer_prefix("file_");
```

Names are matched on root variable references (not attributes, literals,
or unrelated names). Prefix matching explicitly opts in every matching
root name. The usual `load_merged` remains strict and does not defer any
names.
Exact names and prefixes must be ASCII identifiers (`[A-Za-z_][A-Za-z0-9_]*`);
invalid options are rejected at load time.

For example, the following string values can be loaded without runtime
values in the context:

```toml
[command]
todoke = '{{ vars.program }} {{ group }} {{ file_path }} {{ cap[0] }} {{ passthrough | join(sep=" ") }}'
shun = '{{ args }} {{ args_list | join(sep=" ") }} {{ file_name }}'
mixed = '{{ group ~ ":" ~ vars.program }}'
```

`vars.program` in the first line renders at load time (including from an
included file). Any output tag containing a free runtime-only reference is
preserved **whole**, including filters, indexing and whitespace-control
delimiters. The `mixed` tag above is not partially evaluated. At execution
time, call `Engine::render` on the loaded string with actual runtime
values and any other context used by its deferred tags, including `vars`
from `merged.vars` and `system` if referenced.

Supported positions are TOML string values, including strings in arrays,
inline tables and `[vars]`. Runtime-only references in control statements,
assignments, include paths, TOML keys, table headers and unquoted values
are unsupported. A tag mixing runtime-only references and load-time
local variables cannot be deferred because those locals will not exist
in the execution-time context. Tera comments and raw blocks are not
interpreted as runtime references. Undeclared names in ordinary load-time
expressions still cause normal Tera errors.

Values containing deferred tags may be copied directly into other string
values (for example, `{{ vars.command }}`). They cannot be inspected,
filtered, indexed as strings, assigned to load-time locals or used in
control expressions. Use a runtime-only reference in the original output
expression instead. Dynamic selection from a container holding deferred
values is also unsupported; use a static field or index.

Deferred tags retain their source spelling, not TOML-decoded spelling.
In particular, a backslash escape inside a deferred tag in a TOML basic
string is not decoded before the second Tera render. Check escaping against
Tera's runtime syntax, or use TOML literal strings to avoid that ambiguity.

### Consumer compatibility policies

The default remains per-source rendering, cumulative vars and recursive
merge. For todoke-style sibling includes, use
`LoadOptions::new().with_vars_scope(VarsScope::SiblingIsolated)`: every sibling
inherits the same scope and the declaring file sees all child contributions.
Include paths are rendered as decoded strings and encoded back into TOML;
`~/` resolves relative to the user's home directory at every nesting level.

For shun-style merge-before-render:

```rust
use teravars::{LoadOptions, MergePolicy, RenderMode};

let mut options = LoadOptions::new()
    .default_merge_policy(MergePolicy::Replace)
    .with_render_mode(RenderMode::MergeBeforeRender)
    .preserve_unresolved(true)
    .recover_errors(true)
    .independent_roots(true)
    .raw_vars_single_pass(true)
    .preserve_comment_only(true)
    .defer("args")
    .defer("args_list")
    .defer_prefix("file_")
    .defer_function("now");
for key in ["apps", "scan_dirs", "overrides"] {
    options = options.merge_policy(key, MergePolicy::AppendArray);
}
for key in ["vars", "keybindings", "theme", "log"] {
    options = options.merge_policy(key, MergePolicy::ShallowTable);
}
```

Use `discover_config_files_with` and `DiscoveryOptions` for explicit filename
matching, order, file type and enumeration error policies. `AnyEntry` includes
directories and dangling symlinks so the loader can report their failures.
`allow_empty_extra` accepts `config..toml`.

Use `load_merged_report(sources, &mut engine, &context, &options)` to inspect
`report.diagnostics` and `report.rendered`: a failed root may still have
rendered text and included vars in strict per-source mode. With recovery
enabled, failed roots do not contribute to merged tables. Diagnostics carry
source identity, byte spans and one-based line/column where available, plus
the include ancestry from outermost to innermost. Rendered parse locations
refer to the text before deferred marker restoration.
`report.error` identifies a fatal failure; diagnostics marked `recovered`
belong to discarded roots and do not by themselves mean the load failed.

Merge-before-render requires parseable TOML before templating: string values
can contain template control blocks, but document-level Tera blocks and
templated keys/headers are not supported. There is no per-source rendered
text in this mode, because only final merged values are rendered. Raw vars
remain in `merged.config["vars"]`; with `preserve_unresolved(true)`, strings
that fail rendering are retained. Explicitly deferred runtime names/functions
are retained independently, not partially evaluated. This preserves runtime
template syntax such as `args_list.0` verbatim for the consumer's own renderer.

The three compatibility options are independent and disabled by default.
`independent_roots(true)` allows filesystem aliases and shared includes to
contribute once per top-level root; duplicate includes and cycles within a
root still fail, and named sources remain unique. In merge-before-render
mode, `raw_vars_single_pass(true)` keeps both returned vars tables raw and
renders other strings once using the final raw bindings: `{{ vars.runtime }}`
can become `{{ args }}` without evaluating it again. Direct runtime templates
remain intact. `preserve_comment_only(true)` keeps closed Tera comments and
surrounding literal text when no output or control tags occur outside comments.
Mixed templates still follow the normal render and deferral rules. Both
string-rendering options require `MergeBeforeRender`.

### Whole-value runtime deferral

For Shun's native load-time name check, opt in to `whole_value_deferral(true)`.
This option requires `MergeBeforeRender` and is disabled by default.

```rust,ignore
let options = LoadOptions::new()
    .with_render_mode(RenderMode::MergeBeforeRender)
    .defer("args")
    .whole_value_deferral(true);
```

It matches deferred names and prefixes throughout decoded strings, including
literal text (`args {{ now() }}`), quoted arguments, comments and raw blocks.
Identifier boundaries are Unicode-aware and member names immediately after
a dot are excluded (`vars.args`). Without this option, names are detected
only inside tags. Function deferral continues to detect calls inside tags.

### Render-before-merge policies (per-source mode)

Three more opt-ins extend the default per-source mode for consumers that
render each document before merging and need the rendered text back. They are
independent, disabled by default, and rejected with `MergeBeforeRender`.

```rust
use teravars::{LoadOptions, VarsScope};

let options = LoadOptions::new()
    .defer("group")
    .with_vars_scope(VarsScope::SiblingIsolated)
    .preserve_comments(true)
    .tolerant_vars(true)
    .capture_bindings(true);
```

- `preserve_comments(true)`: ordinary TOML comments stay in
  `RenderedSource::rendered`, including for embedded string sources. Comment
  text is never evaluated as a template; a comment inside a conditional block
  or loop is emitted exactly as often as the block is. Merged tables are
  unchanged. Source-stage diagnostic spans index the original text, and
  rendered-stage spans index the returned text.
- `tolerant_vars(true)`: `[vars]` is read one assignment at a time. Declarations
  inside Tera blocks supply load-time bindings (the candidate set is a superset
  of any one render; a later declaration of a key wins, and the rendered
  document stays authoritative for the merged result). A value with template
  syntax outside a string (`port = {{ vars.base + 1 }}`) is typed from its
  rendered text. A malformed assignment is skipped, so valid and inherited vars
  still render; it is reported as `DiagnosticKind::SourceToml` (with
  `recovered: true`) only when the rendered document is itself invalid TOML,
  next to the `RenderedToml` diagnostic. Such a load still fails and its
  rendered text is returned in the report; an invalid document is never merged.
- `capture_bindings(true)`: a deferred expression that also reads load-time
  names, e.g. `{{ group ~ vars.suffix }}`, is emitted as
  `{% set vars = {"suffix": "local"} %}{{ group ~ vars.suffix }}`. Tera itself
  evaluates each statically named attribute (`vars.a.b`, `env["HOME"]`, a
  `{% set %}` local, a loop variable) when the tag is emitted, so the value the
  declaring source saw survives sibling includes and the later dispatch. Only
  the named attributes are captured. A root that exists but lacks the named
  attribute is bound to an empty map, so the dispatch context cannot supply
  what the source lacked; a name no source defines is left to the dispatch
  context. Captured text is the deferred template itself: its rendering at
  dispatch is equivalent to evaluating the original expression in the
  declaring source.

`~/` (and `~\` on Windows) include paths always resolve against the home
directory, never against a `~` directory next to the config.

## Cargo features

| feature       | default | what it adds |
|---------------|---------|--------------|
| `std-helpers` | yes     | functions: `env(name, default?)`, `home()`, `is_windows()`, `is_linux()`, `is_mac()`. filters: `\| hash`, `\| port_offset(start, range)`, [path filters](#path-filters) |
| `shell`       | no      | `ps()` / `psf()` (Windows), `bash()` / `bashf()` (Unix) |
| `merge`       | no      | `load_merged()` / `discover_config_files()` — yui/shun-style multi-file config loading |
| `tracing`     | no      | emit `tracing` events from internal operations |

The point: today, every yukimemi/* tool that consumes a TOML config
written by-hand re-implements

1. *"Pre-extract `[vars]` from the raw text so the template can
   reference its own vars."*
2. *"Iteratively resolve `vars.a = "{{ vars.b }}"` cross-refs."*
3. *"Standard Tera helpers like `env(name='X')`, `is_windows()`."*
4. *"A standard system context with os / arch / user / host."*
5. *"Multi-file merge with vars accumulating across files."*

…and they all do it slightly differently. teravars is the one place
that intent lives.

## License

Same as the parent projects: MIT.

[Tera]: https://keats.github.io/tera/
[shun]: https://github.com/yukimemi/shun
[rvpm]: https://github.com/yukimemi/rvpm
[todoke]: https://github.com/yukimemi/todoke
[yui]: https://github.com/yukimemi/yui
