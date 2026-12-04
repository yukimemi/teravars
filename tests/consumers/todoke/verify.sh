#!/usr/bin/env bash
# Migrate a disposable checkout of todoke onto a teravars candidate and run
# todoke's own config, template and CLI tests.
#
#   verify.sh [teravars-rev] [workdir]
#
# TODOKE_SRC overrides where todoke is cloned from (default: GitHub). The
# base commit is todoke PR #257 at 9f5ceb1; if the clone lacks it, it is
# fetched from refs/pull/257/head. Nothing outside <workdir> is touched.
set -euo pipefail

BASE=9f5ceb1f2f48f4ae7a2ca49750f4963e027c3db9
rev=${1:-HEAD}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(git -C "$here" rev-parse --show-toplevel)
work=${2:-$(mktemp -d)}
src=${TODOKE_SRC:-https://github.com/yukimemi/todoke}

mkdir -p "$work/teravars"
git -C "$repo" archive "$rev" | tar -x -C "$work/teravars"
echo "teravars candidate: $(git -C "$repo" rev-parse "$rev")"

git clone --quiet --no-checkout "$src" "$work/todoke"
cd "$work/todoke"
git cat-file -e "$BASE^{commit}" 2>/dev/null || git fetch --quiet origin pull/257/head
git checkout --quiet --detach "$BASE"
git apply --index "$here/todoke-migration.patch"
git diff --cached --stat

# Neither the legacy loader nor its compatibility heuristics may remain.
if grep -nE "fn (load_file|needs_compatibility|compatibility_vars|prerender_compat|extract_include|resolve_include|defer_dispatch_exprs)" src/config.rs; then
  echo "legacy loader still present" >&2
  exit 1
fi

cargo test --all-targets -- --test-threads=4
