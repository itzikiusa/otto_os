#!/usr/bin/env bash
# scripts/check.sh — the everyday local gate: CI's checks, scoped to what you
# changed. Mirrors .github/workflows/ci.yml (fmt · clippy -D warnings · nextest ·
# doc-tests · npm run check · npm run test:unit) but only for:
#   * Rust: the workspace crates whose files changed (fmt + clippy) and those
#     crates plus every crate that depends on them (tests — an API change can
#     break a dependent), found via `cargo metadata`;
#   * UI: `npm run check` + `npm run test:unit` + `npm run build` + the bundle
#     budget (scripts/bundle-budget.mjs), only when ui/ changed;
#   * Team Performance: serial unit/server/browser tests when its plugin files
#     changed; requires ui dependencies and Playwright Chromium (also in CI).
#   * guard inputs: docs/contracts/** and the sidebar/sidePane/uiCommands UI
#     files also select the Rust crates whose tests read or mirror them.
# A change to a root build file (Cargo.toml, Cargo.lock, .cargo/, .config/,
# rust-toolchain) selects the whole workspace — exactly the CI gate.
#
# "Changed" = everything that differs from the merge-base with the base branch
# (committed on this branch, staged, unstaged and untracked).
#
# Usage: scripts/check.sh [options]
#   --base REF     compare against REF's merge-base (default: main)
#   --all          whole workspace + UI (what CI runs)
#   --check        rustfmt --check instead of reformatting changed files
#   --no-clippy    skip clippy          --no-test   skip nextest + doc-tests
#                  (--no-test also skips the nextest filter guard)
#   --no-ui        skip the UI gates    --dry-run   print the plan, run nothing
# Env: CARGO=<wrapper> to route cargo builds through a throttle wrapper;
#      NEXTEST_PROFILE (default: default) e.g. `ci` for CI's 4 test processes.
set -euo pipefail

ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
CARGO=${CARGO:-cargo}
BASE=main ALL=0 FMT_CHECK=0 CLIPPY=1 TEST=1 UI=1 DRY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --base) BASE=$2; shift ;;
    --all) ALL=1 ;;
    --check) FMT_CHECK=1 ;;
    --no-clippy) CLIPPY=0 ;;
    --no-test) TEST=0 ;;
    --no-ui) UI=0 ;;
    --dry-run) DRY=1 ;;
    -h | --help) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "check.sh: unknown option $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

step() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
run() {
  printf '+ %s\n' "$*"
  [ "$DRY" = 1 ] || "$@"
}

# ── What changed ──────────────────────────────────────────────────────────────
if [ "$ALL" = 0 ]; then
  mb=$(git merge-base HEAD "$BASE" 2>/dev/null) || {
    echo "check.sh: no merge-base with '$BASE' — pass --base REF or --all" >&2
    exit 2
  }
  CHANGED=$( { git diff --name-only "$mb"; git ls-files --others --exclude-standard; } | sort -u)
else
  CHANGED=""
fi

# Map changed paths → workspace packages (changed) and add reverse dependents
# (tested). Prints two lines: "changed: a b" / "tested: a b c" (or "all").
SCOPE=$(
  printf '%s\n' "$CHANGED" | ALL=$ALL python3 -c '
import json, os, subprocess, sys
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"]))
root = meta["workspace_root"] + "/"
members = set(meta["workspace_members"])
pkgs = [p for p in meta["packages"] if p["id"] in members]
dirs = {p["name"]: os.path.dirname(p["manifest_path"])[len(root):] + "/" for p in pkgs}
changed_paths = [l for l in sys.stdin.read().splitlines() if l]
build_files = ("Cargo.toml", "Cargo.lock", ".cargo/", ".config/", "rust-toolchain", "vendor/")
if os.environ["ALL"] == "1" or any(c.startswith(build_files) for c in changed_paths):
    print("changed: all"); print("tested: all"); sys.exit()
changed = sorted({n for n, d in dirs.items() for c in changed_paths if c.startswith(d)})
# Non-crate inputs that Rust guard tests read or mirror: the route/policy
# inventories and ws.md drift guard (otto-server) and the ui-commands catalog
# (include_str! in otto-mcp), pane keys and UI telemetry page ids.
# A docs- or UI-only change must still run those tests (S12-311).
GUARD_INPUTS = {
    "docs/contracts/": ("otto-server", "otto-mcp"),
    "ui/src/plugins/": ("otto-mcp", "otto-telemetry"),
    "ui/src/lib/sidebar.ts": ("otto-mcp",),
    "ui/src/lib/sidePane.ts": ("otto-mcp",),
    "ui/src/lib/uiCommands": ("otto-mcp",),
    "ui/src/lib/api/scriptCryptoVectors.json": ("otto-apiclient",),
    "ui/src/modules/api/saved/scriptExamples.ts": ("otto-apiclient",),
}
guarded = {p for pre, ps in GUARD_INPUTS.items() for c in changed_paths if c.startswith(pre) for p in ps if p in dirs}
# reverse-dependency closure over workspace path dependencies
rdeps = {n: set() for n in dirs}
for p in pkgs:
    for d in p["dependencies"]:
        if d["name"] in rdeps and d.get("path"):
            rdeps[d["name"]].add(p["name"])
seen, todo = set(changed) | guarded, sorted(set(changed) | guarded)
while todo:
    for r in rdeps[todo.pop()]:
        if r not in seen:
            seen.add(r); todo.append(r)
print("changed:", *changed); print("tested:", *sorted(seen))
'
)
RUST_CHANGED=$(printf '%s\n' "$SCOPE" | sed -n 's/^changed: *//p')
RUST_TESTED=$(printf '%s\n' "$SCOPE" | sed -n 's/^tested: *//p')
UI_CHANGED=0
if [ "$ALL" = 1 ] || printf '%s\n' "$CHANGED" | grep -q '^ui/'; then UI_CHANGED=1; fi
PLUGIN_CHANGED=0
if [ "$ALL" = 1 ] || printf '%s\n' "$CHANGED" | grep -q '^examples/plugins/team-performance/'; then PLUGIN_CHANGED=1; fi

pkg_args() { # "a b" → -p a -p b ; "all" → --workspace
  if [ "$1" = all ]; then echo --workspace; else for p in $1; do printf -- '-p %s ' "$p"; done; fi
}

if [ "$ALL" = 1 ]; then echo "base:          (all)"; else echo "base:          $BASE @ $(git rev-parse --short "$mb")"; fi
echo "rust changed:  ${RUST_CHANGED:-none}"
echo "rust tested:   ${RUST_TESTED:-none}"
echo "ui changed:    $( [ "$UI_CHANGED" = 1 ] && echo yes || echo no)"
echo "plugin changed: $( [ "$PLUGIN_CHANGED" = 1 ] && echo yes || echo no)"

# ── Cheap guards first (~1 s, no compilation) ────────────────────────────────
# fmt + the static ratchets run before any build so a LOC-ratchet or guard
# failure shows up in seconds, not after a 5-20 min clippy/nextest build.
if [ -n "$RUST_CHANGED" ] || [ -n "$RUST_TESTED" ]; then
  step "rustfmt"
  # cargo fmt, as CI: each crate at its own edition (otto-flows is 2024).
  FMT_PKGS=$([ "$RUST_CHANGED" = all ] && echo --all || pkg_args "$RUST_CHANGED")
  if [ -z "$RUST_CHANGED" ]; then
    echo "(no changed crates)"
  elif [ "$FMT_CHECK" = 1 ]; then
    # shellcheck disable=SC2086
    run "$CARGO" fmt $FMT_PKGS --check
  else
    # shellcheck disable=SC2086
    run "$CARGO" fmt $FMT_PKGS
  fi
fi

# God-module LOC ratchet (CI: Rust job) — cheap, so whenever Rust changed.
if [ -n "$RUST_CHANGED" ]; then
  step "rust LOC ratchet"
  run python3 scripts/loc-ratchet.py
fi

# Repo-wide static ratchet guards (keyed-lock, OTTO_E2E, prompt-submit, raw C0
# control bytes, UI module→lib re-export shims) — shared with CI
# (.github/workflows/ci.yml) so local and CI enforce the exact same rules.
if [ -n "$RUST_CHANGED" ] && [ "$UI_CHANGED" = 1 ]; then
  step "repo static guards (rust + ui + control bytes)"
  run python3 scripts/repo-guards.py --all
elif [ -n "$RUST_CHANGED" ]; then
  step "repo static guards (rust + control bytes)"
  run python3 scripts/repo-guards.py --rust
elif [ "$UI_CHANGED" = 1 ]; then
  step "repo static guards (ui + control bytes)"
  run python3 scripts/repo-guards.py --ui
else
  step "repo static guards (control bytes)"
  run python3 scripts/repo-guards.py --only c0-bytes
fi

# Tier A deterministic performance regression guards (SQLite migration query
# plans + cross-stack constant/AST ratchets, ~0.4s, zero compilation).
step "perf regression guards (Tier A: SQLite plans + static ratchets)"
run python3 scripts/perf-guards.py

# ── UI (in the background while Rust builds) ─────────────────────────────────
ui_phase() {
  run npm --prefix ui run check
  run npm --prefix ui run test:unit
  # CI's UI job also builds and checks the gzip bundle budget; a deleted or
  # grown chunk fails there, so catch it here too (S12-303).
  run npm --prefix ui run build
  run node ui/scripts/bundle-budget.mjs
}
RUST_HEAVY=0
if [ -n "$RUST_CHANGED" ] || [ -n "$RUST_TESTED" ]; then
  if { [ "$CLIPPY" = 1 ] && [ -n "$RUST_CHANGED" ]; } || [ "$TEST" = 1 ] || [ "$ALL" = 1 ]; then RUST_HEAVY=1; fi
fi
UI_RUN=0
if [ "$UI" = 1 ] && [ "$UI_CHANGED" = 1 ]; then UI_RUN=1; fi
UI_PID="" UI_LOG=""
if [ "$UI_RUN" = 1 ] && [ "$RUST_HEAVY" = 1 ] && [ "$DRY" != 1 ]; then
  # Both phases selected: the UI gates run concurrently, captured to a log
  # that is printed whole after the Rust phase (never interleaved).
  UI_LOG=$(mktemp "${TMPDIR:-/tmp}/check-ui.XXXXXX")
  step "ui: npm run check + test:unit + build + bundle budget (background → $UI_LOG)"
  ( set -e; ui_phase ) >"$UI_LOG" 2>&1 &
  UI_PID=$!
elif [ "$UI_RUN" = 1 ]; then
  step "ui: npm run check + test:unit + build + bundle budget"
  ui_phase
fi

# ── Rust build phase (clippy, tests, rustdoc) ────────────────────────────────
rust_phase() {
if [ -n "$RUST_CHANGED" ] || [ -n "$RUST_TESTED" ]; then
  # 30 GB must stay free at all times (scripts/disk-guard.sh says why): a
  # workspace test build peaks at ~35 GB of target/, a few crates at ~15.
  # Refuse up front, and stop the build if the disk still drops under it.
  # Gate builds are one-off: incremental mode keeps a second copy of every
  # crate's codegen (4.7 GB of a partial ottod build, 2026-10-12) and splits
  # each into up to 256 units that all sit on disk while linking — most of a
  # 30-40 GB workspace test build. CI already builds this way (rust-cache sets
  # CARGO_INCREMENTAL=0). Day-to-day
  # `cargo run` keeps it.
  export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
  step "disk guard"
  NEED_GB=15
  # "all", or most of the workspace by name (an otto-core change): ~35 GB.
  if [ "$RUST_TESTED" = all ] || [ "$(wc -w <<<"$RUST_TESTED")" -gt 15 ]; then NEED_GB=35; fi
  run bash "$ROOT/scripts/disk-guard.sh" check "$NEED_GB" check
  if [ "$DRY" != 1 ] && [ "${DISK_GUARD:-1}" != 0 ]; then
    bash "$ROOT/scripts/disk-guard.sh" watch $$ check &
    GUARD_PID=$!
    trap 'kill "$GUARD_PID" 2>/dev/null || true' EXIT
  fi
  if [ "$CLIPPY" = 1 ] && [ -n "$RUST_CHANGED" ]; then
    step "clippy (changed crates, all targets, -D warnings)"
    # CI's feature set (`--features otto-server/test-util`) whenever otto-server
    # is in scope, so local clippy reuses CI-shaped artifacts and results.
    CLIPPY_FEATURES=""
    case " $RUST_CHANGED " in *" all "* | *" otto-server "*) CLIPPY_FEATURES="--features otto-server/test-util" ;; esac
    # shellcheck disable=SC2046,SC2086
    run "$CARGO" clippy $(pkg_args "$RUST_CHANGED") --all-targets $CLIPPY_FEATURES -- -D warnings
  fi

  if [ "$TEST" = 1 ]; then
    step "tests (changed crates + reverse dependents)"
    if cargo nextest --version >/dev/null 2>&1; then
      # shellcheck disable=SC2046
      run "$CARGO" nextest run $(pkg_args "$RUST_TESTED") --profile "${NEXTEST_PROFILE:-default}" --no-fail-fast
    else
      echo "(cargo-nextest not installed — falling back to cargo test; see AGENTS.md)"
      # shellcheck disable=SC2046
      run "$CARGO" test $(pkg_args "$RUST_TESTED") --tests --no-fail-fast
    fi
    # CI's separate doc-test gate. Only packages with a library have doc-tests.
    if [ "$RUST_TESTED" = all ]; then
      run "$CARGO" test --workspace --doc
    else
      LIBS=$(cargo metadata --format-version 1 --no-deps --offline | python3 -c '
import json, sys
want = set(sys.argv[1:])
for p in json.load(sys.stdin)["packages"]:
    if p["name"] in want and any("lib" in t["kind"] for t in p["targets"]):
        print(p["name"])
' $RUST_TESTED | xargs)
      # shellcheck disable=SC2046
      [ -z "$LIBS" ] || run "$CARGO" test $(pkg_args "$LIBS") --doc
    fi
    # CI's nextest override-filter guard (Rust job) whenever the config it
    # checks changed — every override disjunct must still match a test.
    if [ "$ALL" = 1 ] || printf '%s\n' "$CHANGED" | grep -q '^\.config/nextest\.toml$'; then
      if cargo nextest --version >/dev/null 2>&1; then
        run python3 scripts/check-nextest-filters.py
      else
        echo "(cargo-nextest not installed — skipping scripts/check-nextest-filters.py)"
      fi
    fi
  fi
fi

# Intra-doc links that point at renamed or deleted items (maintainability-3-11)
# — only in --all (a full doc build is not cheap).
if [ "$ALL" = 1 ]; then
  step "rustdoc: broken intra-doc links"
  run env RUSTDOCFLAGS="-D rustdoc::broken_intra_doc_links" "$CARGO" doc --workspace --no-deps
fi
}
RUST_RC=0
set +e
( set -e; rust_phase )
RUST_RC=$?
set -e
UI_RC=0
if [ -n "$UI_PID" ]; then
  wait "$UI_PID" || UI_RC=$?
  step "ui: output (exit $UI_RC)"
  cat "$UI_LOG"
  rm -f "$UI_LOG"
fi
if [ "$RUST_RC" != 0 ] || [ "$UI_RC" != 0 ]; then
  echo "check.sh: FAILED (rust exit $RUST_RC, ui exit $UI_RC)" >&2
  exit 1
fi

if [ "$TEST" = 1 ] && [ "$PLUGIN_CHANGED" = 1 ]; then
  step "Team Performance: serial unit, server and required-browser regressions"
  (
    cd examples/plugins/team-performance
    run env OTTO_TP_REQUIRE_BROWSER=1 node --test --test-concurrency=1 test/*.test.js
  )
fi

if [ -z "$RUST_CHANGED" ] && [ "$UI_CHANGED" = 0 ] && [ "$PLUGIN_CHANGED" = 0 ]; then
  echo "nothing to check (no Rust or UI changes vs $BASE)"
fi
step "done"
