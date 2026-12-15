#!/usr/bin/env bash
# scripts/perf-guard.sh — <30-second deterministic performance regression guard suite.
#
# Zero wall-clock timers, zero Playwright/ClickHouse/otto-server links.
# Three tiers:
#   * Tier A (<0.8s):  scripts/perf-guards.py (:memory: SQLite migrations +
#                      EXPLAIN QUERY PLAN zero-SCAN/TEMP-BTREE checks +
#                      cross-stack Rust/Tauri/UI static constant & AST ratchets)
#   * Tier B (<2.0s):  ui/unit/perfGuards.test.ts (deterministic UI eviction,
#                      batch, lane, and network-call counter invariants)
#   * Tier C (<18s):   leaf-crate `--lib` `perf_guard_*` operation-count unit
#                      tests across vendor/vt100 + 19 pure-Rust leaf crates
#
# Usage: scripts/perf-guard.sh [options]
#   --fast         Tier A + Tier B only (<3s, zero Cargo invocation)
#   --all          all 3 tiers across every perf-guarded leaf crate (<30s warm)
#   --base REF     compare changed crates against REF's merge-base (default: main)
#   --dry-run      print the planned commands without running them
# Env: CARGO=<wrapper>, NODE=<node binary>, NEXTEST_PROFILE (default: default)
set -euo pipefail

ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
CARGO=${CARGO:-cargo}
NODE=${NODE:-node}
BASE=main
MODE=scoped
DRY=0

while [ $# -gt 0 ]; do
  case "$1" in
    --fast) MODE=fast ;;
    --all) MODE=all ;;
    --base) BASE=$2; shift ;;
    --dry-run) DRY=1 ;;
    -h | --help) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "perf-guard.sh: unknown option $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

# 19 pure-Rust leaf crates (keep `otto-brokers` out to stay CMake/librdkafka-free).
LEAF_CRATES=(
  otto-pty
  otto-sessions
  otto-dbviewer
  otto-git
  otto-transcript
  otto-usage
  otto-vault
  otto-state
  otto-keychain
  otto-connections
  otto-apiclient
  otto-argocd
  otto-channels
  otto-gha
  otto-insights
  otto-issues
  otto-jenkins
  otto-k8s
  otto-simulators
)

now_ms() {
  python3 -c 'import time; print(int(time.time() * 1000))'
}

step() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }

T_TOTAL_START=$(now_ms)

# ── Tier A + Tier B (parallel, <3s) ───────────────────────────────────────────
step "Tier A (scripts/perf-guards.py) + Tier B (ui/unit/perfGuards.test.ts)"
if [ "$DRY" = 1 ]; then
  echo "+ python3 scripts/perf-guards.py"
  echo "+ (cd ui && $NODE --test unit/perfGuards.test.ts)"
else
  TMP_LOG_DIR=$(mktemp -d)
  trap 'rm -rf "$TMP_LOG_DIR"' EXIT

  (
    t0=$(now_ms)
    set +e
    python3 scripts/perf-guards.py >"$TMP_LOG_DIR/tier_a.log" 2>&1
    rc=$?
    t1=$(now_ms)
    echo "$((t1 - t0))" >"$TMP_LOG_DIR/tier_a.ms"
    exit "$rc"
  ) &
  pid_a=$!

  (
    t0=$(now_ms)
    set +e
    (cd ui && "$NODE" --test unit/perfGuards.test.ts) >"$TMP_LOG_DIR/tier_b.log" 2>&1
    rc=$?
    t1=$(now_ms)
    echo "$((t1 - t0))" >"$TMP_LOG_DIR/tier_b.ms"
    exit "$rc"
  ) &
  pid_b=$!

  rc_a=0; wait "$pid_a" || rc_a=$?
  rc_b=0; wait "$pid_b" || rc_b=$?

  ms_a=$(cat "$TMP_LOG_DIR/tier_a.ms" 2>/dev/null || echo 0)
  ms_b=$(cat "$TMP_LOG_DIR/tier_b.ms" 2>/dev/null || echo 0)

  echo "--- Tier A (${ms_a}ms) ---"
  cat "$TMP_LOG_DIR/tier_a.log"
  echo "--- Tier B (${ms_b}ms) ---"
  cat "$TMP_LOG_DIR/tier_b.log"

  if [ "$rc_a" != 0 ] || [ "$rc_b" != 0 ]; then
    echo "perf-guard: Tier A/B failed (tier_a=$rc_a, tier_b=$rc_b)" >&2
    exit 1
  fi
fi

if [ "$MODE" = fast ]; then
  T_TOTAL_END=$(now_ms)
  printf '\nperf-guard (--fast): PASS in %dms\n' "$((T_TOTAL_END - T_TOTAL_START))"
  exit 0
fi

# ── Tier C (scoped or --all leaf-crate --lib perf_guard_* tests) ──────────────
SELECTED_CRATES=()

if [ "$MODE" = all ]; then
  SELECTED_CRATES=("${LEAF_CRATES[@]}")
else
  if mb=$(git merge-base HEAD "$BASE" 2>/dev/null); then
    CHANGED=$({ git diff --name-only "$mb"; git ls-files --others --exclude-standard; } | sort -u)
  else
    CHANGED=""
  fi
  if printf '%s\n' "$CHANGED" | grep -qE '^(Cargo\.toml|Cargo\.lock|\.cargo/|\.config/|rust-toolchain)'; then
    SELECTED_CRATES=("${LEAF_CRATES[@]}")
  else
    if printf '%s\n' "$CHANGED" | grep -q '^vendor/vt100/'; then
      SELECTED_CRATES+=(otto-pty)
    fi
    for c in "${LEAF_CRATES[@]}"; do
      if printf '%s\n' "$CHANGED" | grep -q "^crates/${c}/"; then
        # Avoid duplicate otto-pty when both vendor/vt100 and crates/otto-pty changed.
        if [ "$c" != "otto-pty" ] || [ "${#SELECTED_CRATES[@]}" -eq 0 ] || [ "${SELECTED_CRATES[0]}" != "otto-pty" ]; then
          SELECTED_CRATES+=("$c")
        fi
      fi
    done
  fi
fi

if [ "${#SELECTED_CRATES[@]}" = 0 ]; then
  step "Tier C (no perf-guarded Rust leaf crates changed vs $BASE — skipped)"
  T_TOTAL_END=$(now_ms)
  printf '\nperf-guard (scoped): PASS in %dms\n' "$((T_TOTAL_END - T_TOTAL_START))"
  exit 0
fi

step "Tier C (leaf-crate --lib perf_guard_* tests)"
T_C_START=$(now_ms)

PKG_FLAGS=()
for c in "${SELECTED_CRATES[@]}"; do
  PKG_FLAGS+=(-p "$c")
done
if "$CARGO" nextest --version >/dev/null 2>&1; then
  echo "+ $CARGO nextest run ${PKG_FLAGS[*]} --lib -E 'test(/perf_guard_/)' --profile ${NEXTEST_PROFILE:-default} --no-fail-fast"
  if [ "$DRY" != 1 ]; then
    "$CARGO" nextest run "${PKG_FLAGS[@]}" --lib -E 'test(/perf_guard_/)' --profile "${NEXTEST_PROFILE:-default}" --no-fail-fast
  fi
else
  echo "+ $CARGO test ${PKG_FLAGS[*]} --lib perf_guard_ --no-fail-fast"
  if [ "$DRY" != 1 ]; then
    "$CARGO" test "${PKG_FLAGS[@]}" --lib perf_guard_ --no-fail-fast
  fi
fi

T_C_END=$(now_ms)
T_TOTAL_END=$(now_ms)
printf '\nperf-guard (%s): PASS (Tier C: %dms, Total: %dms)\n' \
  "$MODE" "$((T_C_END - T_C_START))" "$((T_TOTAL_END - T_TOTAL_START))"
