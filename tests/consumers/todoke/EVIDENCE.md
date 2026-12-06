# todoke consumer migration (issue #238)

Demonstrates that todoke's own tests pass on teravars alone, with todoke's
include loader and compatibility heuristics deleted. Production work (the
retained todoke worktree and PR #257) is not touched: everything runs in a
disposable clone.

## What was run

```sh
tests/consumers/todoke/verify.sh <teravars-rev> <workdir>
```

- Base: todoke PR #257 at `9f5ceb1f2f48f4ae7a2ca49750f4963e027c3db9`
  (`refs/pull/257/head` when the clone lacks it).
- Candidate: `git archive` of the teravars revision, placed next to the clone
  as `../teravars` (todoke depends on it by path).
- Patch: `todoke-migration.patch` (this directory), applied with
  `git apply --index`.
- Command: `cargo test --all-targets -- --test-threads=4`.

## Result

Run against teravars commit `899d7ad7a6958445a8424cdd8722aed289dc2737`
on Windows, after the review fixes. The same migration patch applied without
changes; the legacy-loader absence check and all consumer tests passed.

| suite | result |
|-------|--------|
| todoke unit tests (`config`, `template`, `matcher`, `registry`, ...) | 110 passed, 0 failed |
| todoke CLI tests (`tests/cli.rs`, unchanged) | 22 passed, 0 failed |
| teravars focused merge integration tests (all features) | 94 passed, 0 failed |
| teravars merge unit tests (all features) | 23 passed, 0 failed |
| teravars Clippy (all features, library, `-D warnings`) | passed |

Not run: Linux / macOS (the CI matrix covers them), todoke's clippy/fmt gate.
The Windows-only teravars test `backslash_home_include_resolves_against_home_on_windows`
is compiled out elsewhere.

## The patch

`src/config.rs` loses `load_file`, `Loaded`, `extract_include`, `Include`,
`resolve_include`, `needs_compatibility`, `compatibility_vars`,
`mixed_dispatch_expression`, `include_compat_error`, `local_binding_error`,
`prerender_with`, `prerender_compat`, `defer_dispatch_exprs`,
`restore_deferred` and the private-use sentinels (about 500 lines). What is
left is `load_options()`:

```rust
dispatch_load_options()                      // defer(input), defer(group), ...
    .with_vars_scope(VarsScope::SiblingIsolated)
    .preserve_comments(true)
    .tolerant_vars(true)
    .capture_bindings(true)
```

plus `load` / `load_from_str` / `prerender_file` / `prerender` calling
`load_merged_rendered_with` / `load_merged_report`. `Cargo.toml` drops the
now-unused `same-file` and `toml_parser` dependencies and points `teravars` at
the candidate (`version = "0.10"` once released).

### Test changes (all in `src/config.rs`)

Every todoke test that existed at the base commit still passes; three
assertions needed an intentional adaptation:

1. `include_does_not_accept_config_relative_tilde_directory` called the
   deleted `needs_compatibility`. It now asserts that `load_shared`, `load`
   and `prerender_file` all fail: the home-relative include does not fall
   back to the `~` directory next to the config. (At the base commit this
   test failed on plain `cargo test` with teravars 0.8: `~/` was not
   expanded by the library.)
2. `mixed_dispatch_expression_retains_load_bindings` asserted the stored
   template was byte-for-byte `{{ group ~ vars.suffix }}`. It is now
   `{% set vars = {"suffix": "ok"} %}{{ group ~ vars.suffix }}`. The test's
   own dispatch-time assertion (`g-ok` with the final `vars` in context) is
   kept and passes, and
   `mixed_dispatch_expression_retains_include_local_bindings` shows why the
   capture is needed: the final `vars.suffix` is `root`, the include saw
   `local`, and the dispatch result must be `g-local`.
3. `mixed_dispatch_expression_retains_tera_local` asserted that the rendered
   text contained the legacy heuristic's half-evaluated `{{ group }}local`.
   It now parses the rendered TOML and renders `todoke.x.listen` with
   `group = "g-"`, expecting `g-local` (what the loaded config already
   yields).

Equivalence: both the old text and the new text render to the same string for
every dispatch context in which the old text was correct, and the new text
also renders correctly where the old one did not (include-local `vars`,
`{% set %}` locals, loop variables).

## Regression contract exercised

Among others, these existing todoke tests pass unchanged on the library:
`conditional_vars_supply_load_time_bindings`,
`mixed_dispatch_expression_retains_include_local_bindings`,
`rendered_invalid_toml_retains_inherited_vars_and_runtime_expression`,
`rendered_embedded_default_preserves_comments`,
`sibling_includes_do_not_inherit_each_others_vars`,
`home_include_accepts_trailing_tera_comment`,
`include_expansion_preserves_backslashes_in_rendered_toml`,
`include_rejects_hard_link_duplicates`, `include_errors_name_the_files_involved`
and every `tests/cli.rs` test (including
`config_show_rendered_warns_only_for_invalid_toml`).
