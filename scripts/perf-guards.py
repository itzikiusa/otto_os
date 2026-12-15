#!/usr/bin/env python3
"""Tier A (<0.8s) deterministic performance regression guards.

Pure Python 3 stdlib, zero compilation. Runs in `scripts/perf-guard.sh`,
`scripts/check.sh`, and `.github/workflows/ci.yml` (`scripts-and-plugin`).

Guards:
  * sqlite-plans     Applies every migration under
                     `crates/otto-state/migrations/*.sql` to an `:memory:`
                     SQLite database, asserts none of the 24 dropped duplicate
                     indexes from `0300_perf_indexes.sql` were reintroduced,
                     and runs `EXPLAIN QUERY PLAN` on canonical hot Vault,
                     Workflow, MCP, Session, and DB-history queries — failing
                     on any unallowlisted `SCAN` or `TEMP B-TREE`.
  * static-ratchets  Cross-stack constant & structural ratchets across the
                     macOS Tauri supervisor (guarded even on Linux CI), IDE
                     terminal env, usage ingestion SQLite config, vt100 live
                     rewrap cap, PTY snapshot concurrency, Terminal reconnect /
                     view-attach, TermPark memory budget, KeepAlivePool cap and
                     layout-preserving `.page-slot.inactive`, DB snapshot cap,
                     Git graph cache cap, and `$state.raw` on wholesale store
                     datasets.

Usage:
    python3 scripts/perf-guards.py              # all guards (default)
    python3 scripts/perf-guards.py --sqlite     # SQLite plans & index guard
    python3 scripts/perf-guards.py --static     # cross-stack static ratchets
    python3 scripts/perf-guards.py --only NAME [NAME ...]
"""

from __future__ import annotations

import argparse
import ast
import operator
import re
import sqlite3
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

ALL_GUARDS = ("sqlite-plans", "static-ratchets")

# 24 verified strict-prefix / exact duplicate non-unique indexes dropped by
# `0300_perf_indexes.sql`. Re-introducing any of them regresses B-tree write
# amplification and page-cache pressure.
DROPPED_DUPLICATE_INDEXES: tuple[str, ...] = (
    "idx_vault_links_src",
    "idx_vault_tags_path",
    "idx_audit_log_action",
    "idx_audit_log_user",
    "idx_work_artifacts_item",
    "idx_api_requests_ws",
    "idx_auth_sessions_user",
    "idx_connection_sections_ws",
    "idx_goal_loop_iters",
    "idx_ide_local_sdks_host",
    "idx_mcp_allowlist_ws",
    "idx_mcp_servers_ws",
    "idx_mcp_tools_server",
    "idx_memories_ws",
    "idx_notifications_user",
    "idx_product_versions_story",
    "idx_product_transcripts_story_created_id",
    "idx_product_transcripts_story",
    "idx_provider_accounts_owner",
    "idx_scheduled_tasks_enabled",
    "idx_swarm_runs_task",
    "idx_swarm_tasks_swarm",
    "idx_work_edges_from",
    "idx_workflow_runs_wf",
)

_DST_BASE = (
    "substr(lower(l.dst_path), "
    "length(rtrim(lower(l.dst_path), replace(lower(l.dst_path), '/', ''))) + 1)"
)
_RAW_BASE = (
    "substr(lower(trim(l.raw_target)), "
    "length(rtrim(lower(trim(l.raw_target)), replace(lower(trim(l.raw_target)), '/', ''))) + 1)"
)
_RAW_BASE_UNQUAL = (
    "substr(lower(trim(raw_target)), "
    "length(rtrim(lower(trim(raw_target)), replace(lower(trim(raw_target)), '/', ''))) + 1)"
)

# Canonical hot queries that MUST stay free of full-table SCAN and TEMP B-TREE.
# Each entry is (name, sql, expected_index_substrings).
CANONICAL_QUERIES: tuple[tuple[str, str, tuple[str, ...]], ...] = (
    (
        "vault_links_to_exact",
        f"""
        SELECT n.path FROM vault_notes n
        WHERE n.vault_id = 1 AND n.path IN (
            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc
            WHERE l.vault_id = 1 AND l.dst_path IS NOT NULL
              AND {_DST_BASE} = 'target.md'
              AND (lower(l.dst_path) = 'dir/target.md'
                   OR lower(l.dst_path) LIKE '%/dir/target.md' ESCAPE '\\')
            UNION ALL
            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc
            WHERE l.vault_id = 1
              AND {_RAW_BASE} IN ('target', 'target.md')
              AND lower(l.raw_target) IN ('dir/target', 'dir/target.md')
        )
        """,
        ("idx_vault_links_dst_base_lc", "idx_vault_links_raw_base_lc"),
    ),
    (
        "vault_links_to_stem",
        f"""
        SELECT n.path FROM vault_notes n
        WHERE n.vault_id = 1 AND n.path IN (
            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_dst_base_lc
            WHERE l.vault_id = 1 AND l.dst_path IS NOT NULL
              AND {_DST_BASE} IN ('target', 'target.md')
            UNION ALL
            SELECT l.src_path FROM vault_links l INDEXED BY idx_vault_links_raw_base_lc
            WHERE l.vault_id = 1
              AND {_RAW_BASE} = 'target'
              AND lower(l.raw_target) = 'target'
        )
        """,
        ("idx_vault_links_dst_base_lc", "idx_vault_links_raw_base_lc"),
    ),
    (
        "vault_links_mentioning",
        f"""
        SELECT rowid, src_path, raw_target, dst_path
        FROM vault_links INDEXED BY idx_vault_links_raw_base_lc
        WHERE vault_id = 1
          AND {_RAW_BASE_UNQUAL} IN ('needle', 'needle.md', '', '.', '..')
          AND instr(lower(raw_target), 'needle') > 0
        """,
        ("idx_vault_links_raw_base_lc",),
    ),
    (
        "vault_stale",
        """
        SELECT n.path FROM vault_notes n
        WHERE n.vault_id = 1
          AND (lower(COALESCE(json_extract(n.frontmatter_json, '$.status'), '')) = 'stale'
               OR lower(CAST(COALESCE(json_extract(n.frontmatter_json, '$.stale'), '') AS TEXT)) IN ('1', 'true')
               OR (json_extract(n.frontmatter_json, '$.review_at') IS NOT NULL
                   AND trim(CAST(json_extract(n.frontmatter_json, '$.review_at') AS TEXT)) != ''))
        """,
        ("idx_vault_notes_stale_flag",),
    ),
    (
        "vault_status",
        """
        SELECT n.path FROM vault_notes n
        WHERE n.vault_id = 1
          AND json_extract(n.frontmatter_json, '$.status') IS NOT NULL
          AND json_extract(n.frontmatter_json, '$.status') != ''
          AND lower(json_extract(n.frontmatter_json, '$.status')) = lower('draft')
        """,
        ("idx_vault_notes_fm_status",),
    ),
    (
        "vault_okf_type",
        """
        SELECT n.path FROM vault_notes n
        WHERE n.vault_id = 1 AND n.okf_type = 'rfc' COLLATE NOCASE
        """,
        ("idx_vault_notes_type",),
    ),
    (
        "workflow_last_runs",
        """
        SELECT r.workflow_id, r.id, r.status, r.started_at, r.finished_at,
               (SELECT COUNT(*) FROM workflow_runs r2
                WHERE r2.workflow_id = w.id AND r2.status IN ('pending', 'running')) AS running
        FROM workflows w
        JOIN workflow_runs r ON r.id = (
            SELECT r1.id FROM workflow_runs r1
            WHERE r1.workflow_id = w.id
            ORDER BY r1.started_at DESC, r1.id DESC
            LIMIT 1
        )
        WHERE w.workspace_id = 'ws1' AND r.workspace_id = w.workspace_id
        """,
        ("idx_workflow_runs_wf_started_id", "idx_workflow_runs_wf_active"),
    ),
    (
        "workflow_run_search_unfiltered",
        """
        SELECT r.id, r.workflow_id, w.name, COALESCE(v.graph_json, w.graph_json)
        FROM workflow_runs r
        JOIN workflows w ON w.id = r.workflow_id
        LEFT JOIN workflow_versions v ON v.workflow_id = r.workflow_id AND v.version = r.workflow_version
        WHERE r.workspace_id = 'ws1'
        ORDER BY r.started_at DESC, r.id DESC
        LIMIT 31
        """,
        ("idx_workflow_runs_ws_started_id",),
    ),
    (
        "workflow_run_search_attention",
        """
        SELECT r.id, r.workflow_id, w.name, COALESCE(v.graph_json, w.graph_json)
        FROM workflow_runs r
        JOIN workflows w ON w.id = r.workflow_id
        LEFT JOIN workflow_versions v ON v.workflow_id = r.workflow_id AND v.version = r.workflow_version
        WHERE r.workspace_id = 'ws1'
          AND (r.status = 'running' OR r.hold_json IS NOT NULL)
        ORDER BY r.started_at DESC, r.id DESC
        LIMIT 31
        """,
        ("idx_workflow_runs_ws_attention",),
    ),
    (
        "workflow_active_runs",
        """
        SELECT COUNT(*) FROM workflow_runs
        WHERE workflow_id = 'wf1' AND status IN ('pending', 'running')
        """,
        ("idx_workflow_runs_wf_active",),
    ),
    (
        "workflow_running_runs",
        """
        SELECT COUNT(*) FROM workflow_runs
        WHERE workflow_id = 'wf1' AND status = 'running'
        """,
        ("idx_workflow_runs_wf_running",),
    ),
    (
        "mcp_find_usable_in",
        """
        SELECT id FROM mcp_approvals
        WHERE status = 'approved' AND consumed_at IS NULL
          AND tool = 't' AND args_hash = 'h' AND requested_by IS 'u'
        ORDER BY decided_at DESC LIMIT 1
        """,
        ("idx_mcp_approvals_usable",),
    ),
    (
        "mcp_find_pending_in",
        """
        SELECT id FROM mcp_approvals
        WHERE status = 'pending'
          AND tool = 't' AND args_hash = 'h' AND requested_by = 'u'
        ORDER BY created_at DESC LIMIT 1
        """,
        ("idx_mcp_approvals_pending",),
    ),
    (
        "sessions_list_workspace",
        """
        SELECT id FROM sessions
        WHERE workspace_id = 'ws1' AND archived = 0
        ORDER BY created_at DESC
        """,
        ("idx_sessions_ws_arch_created_src",),
    ),
    (
        "db_history_list_conn",
        """
        SELECT id FROM db_query_history
        WHERE connection_id = 'c1'
        ORDER BY created_at DESC LIMIT 50
        """,
        ("idx_db_hist_conn",),
    ),
    (
        "db_history_list_conn_user",
        """
        SELECT id FROM db_query_history
        WHERE connection_id = 'c1' AND user_id = 'u1'
        ORDER BY created_at DESC LIMIT 50
        """,
        ("idx_db_hist_conn_user",),
    ),
    # 0302_product_review_media_indexes.sql canonical queries (I4-3/I4-4/I4-5)
    (
        "product_stories_list",
        """
        SELECT id FROM product_stories
        ORDER BY created_at DESC
        """,
        ("idx_product_stories_created",),
    ),
    (
        "product_stories_watching",
        """
        SELECT id FROM product_stories
        WHERE watch_enabled = 1
        ORDER BY created_at DESC
        """,
        ("idx_product_stories_watching",),
    ),
    (
        "product_analyses_running",
        """
        SELECT id FROM product_analyses
        WHERE status = 'running'
        """,
        ("idx_product_analyses_running",),
    ),
    (
        "pr_reviews_running",
        """
        SELECT id FROM pr_reviews
        WHERE status = 'running'
        """,
        ("idx_pr_reviews_running",),
    ),
    (
        "pr_reviews_orphaned_agents",
        """
        SELECT id, agents_json FROM pr_reviews
        WHERE status != 'running'
          AND (instr(agents_json, '"pending"') > 0
            OR instr(agents_json, '"running"') > 0
            OR instr(agents_json, '"waiting"') > 0)
        """,
        ("idx_pr_reviews_live_agents",),
    ),
    (
        "pr_reviews_latest_id",
        """
        SELECT id FROM pr_reviews
        WHERE repo_id = 'r1' AND pr_number = 7
        ORDER BY created_at DESC
        LIMIT 1
        """,
        ("idx_pr_reviews_repo_pr_created",),
    ),
    (
        "pr_reviews_prior_done",
        """
        SELECT r.id, c.head_sha
        FROM pr_reviews r
        LEFT JOIN review_run_context c ON c.review_id = r.id
        WHERE r.repo_id = 'r1' AND r.pr_number = 7 AND r.status = 'done' AND r.id != 'cur'
        ORDER BY r.created_at DESC
        LIMIT 1
        """,
        ("idx_pr_reviews_repo_pr_created",),
    ),
    (
        "media_3d_jobs_ws",
        """
        SELECT id FROM media_3d_jobs
        WHERE workspace_id = 'ws1'
        ORDER BY created_at DESC, id DESC
        LIMIT 50
        """,
        ("idx_media_3d_jobs_ws_created",),
    ),
    (
        "media_3d_jobs_all",
        """
        SELECT id FROM media_3d_jobs
        ORDER BY created_at DESC, id DESC
        LIMIT 50
        """,
        ("idx_media_3d_jobs_created",),
    ),
    (
        "ws_ids_for_role",
        """
        SELECT workspace_id FROM workspace_members
        WHERE user_id = 'u1' AND role IN ('viewer', 'editor', 'admin')
        """,
        ("idx_ws_members_user",),
    ),
)

# Wholesale-replaced store collections that MUST stay `$state.raw` so large
# lists/maps avoid Svelte 5 deep-proxy overhead (28x-58x slower).
STATE_RAW_REQUIRED: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("ui/src/lib/stores/connectionList.svelte.ts", ("rows", "sections")),
    ("ui/src/lib/stores/workspace.svelte.ts", ("sessions", "otherWsSessions", "archivedSessions")),
    ("ui/src/lib/stores/database.svelte.ts", ("connections", "otherConnections", "schemaRoot", "childrenCache")),
    ("ui/src/lib/stores/brokers.svelte.ts", ("clusters", "sections", "openIds")),
    ("ui/src/lib/stores/product.svelte.ts", ("stories", "versions", "analyses", "transcripts")),
    ("ui/src/lib/stores/personalAgents.svelte.ts", ("agents", "threads", "rooms")),
    ("ui/src/lib/stores/aws.svelte.ts", ("accounts", "regions")),
    ("ui/src/lib/stores/activity.svelte.ts", ("trailBySession", "tasksBySession", "summaryBySession")),
    ("ui/src/lib/stores/notifications.svelte.ts", ("notices",)),
    ("ui/src/lib/stores/transcript.svelte.ts", ("turns", "subagents")),
    ("ui/src/lib/stores/k8s.svelte.ts", ("rows",)),
)

_SAFE_BINOPS = {
    ast.Add: operator.add,
    ast.Sub: operator.sub,
    ast.Mult: operator.mul,
    ast.FloorDiv: operator.floordiv,
    ast.LShift: operator.lshift,
    ast.RShift: operator.rshift,
}


def eval_int_expr(expr: str) -> int:
    """Safely evaluate an integer constant expression like `64 * 1024 * 1024` or `12_000`."""
    cleaned = expr.strip().rstrip(";,")
    # Strip Rust numeric type suffixes like `12usize`, `50u64`, `200_usize`.
    cleaned = re.sub(r"\b(\d[\d_]*)_?(?:usize|isize|u\d+|i\d+)\b", r"\1", cleaned)
    tree = ast.parse(cleaned, mode="eval")

    def _eval(node: ast.AST) -> int:
        if isinstance(node, ast.Expression):
            return _eval(node.body)
        if isinstance(node, ast.Constant) and isinstance(node.value, int) and not isinstance(node.value, bool):
            return int(node.value)
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.UAdd, ast.USub)):
            val = _eval(node.operand)
            return val if isinstance(node.op, ast.UAdd) else -val
        if isinstance(node, ast.BinOp) and type(node.op) in _SAFE_BINOPS:
            return int(_SAFE_BINOPS[type(node.op)](_eval(node.left), _eval(node.right)))
        raise ValueError(f"unsupported integer expression: {expr!r}")

    return _eval(tree)


def apply_migrations(migrations_dir: Path) -> sqlite3.Connection:
    """Apply all numbered SQLite migrations to a fresh `:memory:` connection."""
    conn = sqlite3.connect(":memory:")
    conn.execute("PRAGMA foreign_keys = OFF;")
    files = sorted(migrations_dir.glob("*.sql"))
    if not files:
        raise RuntimeError(f"no migrations found in {migrations_dir}")
    for path in files:
        sql = path.read_text(encoding="utf-8")
        try:
            conn.executescript(sql)
        except sqlite3.Error as exc:
            raise RuntimeError(f"migration {path.name} failed in sqlite3: {exc}") from exc
    return conn


def check_sqlite_connection(
    conn: sqlite3.Connection,
    queries: tuple[tuple[str, str, tuple[str, ...]], ...] = CANONICAL_QUERIES,
    dropped_indexes: tuple[str, ...] = DROPPED_DUPLICATE_INDEXES,
) -> list[str]:
    """Verify dropped duplicate indexes stay gone and canonical queries avoid SCAN/TEMP B-TREE."""
    errors: list[str] = []

    existing_indexes = {
        row[0]
        for row in conn.execute("SELECT name FROM sqlite_master WHERE type = 'index'").fetchall()
    }
    reintroduced = sorted(idx for idx in dropped_indexes if idx in existing_indexes)
    if reintroduced:
        errors.append(
            "reintroduced dropped duplicate index(es) from 0300_perf_indexes.sql: "
            + ", ".join(reintroduced)
        )

    scan_re = re.compile(r"\bSCAN\b")
    indexed_scan_re = re.compile(r"\bSCAN\s+\S+\s+USING\s+(?:COVERING\s+)?INDEX\s+(\S+)")
    temp_btree_re = re.compile(r"\bUSE TEMP B-TREE\b")
    for name, sql, expected_indexes in queries:
        try:
            rows = conn.execute("EXPLAIN QUERY PLAN " + sql).fetchall()
        except sqlite3.Error as exc:
            errors.append(f"sqlite plan [{name}] failed to compile: {exc}")
            continue
        details = [str(row[3]) for row in rows]
        joined = " | ".join(details)
        for line in details:
            if scan_re.search(line):
                idx_m = indexed_scan_re.search(line)
                # Ordered-index and partial-index scans print `SCAN <tbl> USING [COVERING] INDEX <idx>`.
                # Allow those ONLY when SQLite is scanning one of the query's expected indexes.
                if idx_m and idx_m.group(1) in expected_indexes:
                    continue
                errors.append(f"sqlite plan [{name}] contains unallowlisted SCAN: {joined}")
                break
        for line in details:
            if temp_btree_re.search(line):
                errors.append(f"sqlite plan [{name}] contains TEMP B-TREE: {joined}")
                break
        for idx in expected_indexes:
            if idx not in joined:
                errors.append(f"sqlite plan [{name}] missing expected index {idx!r}: {joined}")

    return errors


def check_sqlite_plans(root: Path) -> tuple[int, list[str]]:
    migrations_dir = root / "crates/otto-state/migrations"
    try:
        conn = apply_migrations(migrations_dir)
    except RuntimeError as exc:
        return 0, [str(exc)]
    try:
        errs = check_sqlite_connection(conn)
        return len(CANONICAL_QUERIES), errs
    finally:
        conn.close()


def _extract_const(text: str, name: str, rel: str) -> tuple[int | None, str | None]:
    # Matches Rust `const NAME: Type = EXPR;` and TS `(export )?const NAME(: Type)? = EXPR;`
    pat = re.compile(
        rf"(?:^|\n)\s*(?:pub(?:\([^)]*\))?\s+|export\s+)?const\s+{re.escape(name)}"
        rf"(?:\s*:\s*[^=;\n]+)?\s*=\s*([^;\n]+);"
    )
    m = pat.search(text)
    if not m:
        return None, f"{rel}: missing constant `{name}`"
    try:
        return eval_int_expr(m.group(1)), None
    except ValueError as exc:
        return None, f"{rel}: could not parse `{name}` ({exc})"


def check_supervisor(text: str, rel: str = "apps/desktop/src-tauri/src/supervisor.rs") -> list[str]:
    """Guard macOS Tauri supervisor startup swap invariants (even on Linux CI)."""
    errors: list[str] = []

    prewarm_call = re.search(r"\bprewarm_binary\s*\(", text)
    bootout_call = re.search(r'"bootout"', text)
    if not prewarm_call:
        errors.append(f"{rel}: missing `prewarm_binary(...)` call before launchctl bootout")
    elif not bootout_call:
        errors.append(f"{rel}: missing launchctl `\"bootout\"` call")
    elif prewarm_call.start() > bootout_call.start():
        errors.append(f"{rel}: `prewarm_binary(...)` must occur BEFORE `launchctl bootout`")

    if not re.search(r"\bstruct\s+SwapInProgressGuard\b", text) or not re.search(
        r"\bSwapInProgressGuard::enter\s*\(", text
    ):
        errors.append(f"{rel}: missing `SwapInProgressGuard` enter guard around daemon swap")

    fast_fn = re.search(r"fn\s+can_fast_return_healthy\s*\([^{]*\)\s*->\s*bool\s*\{([^}]*)\}", text, re.S)
    if not fast_fn:
        errors.append(f"{rel}: missing `can_fast_return_healthy` guard function")
    elif "Some(false)" not in fast_fn.group(1):
        errors.append(
            f"{rel}: `can_fast_return_healthy` must require `fast_check == Some(false)`"
        )

    steps_m = re.search(r"const\s+WAIT_GONE_STEPS_MS\s*:\s*&\[u64\]\s*=\s*&\[([^\]]+)\]", text)
    if not steps_m:
        errors.append(f"{rel}: missing `WAIT_GONE_STEPS_MS` poll backoff table")
    else:
        first_raw = steps_m.group(1).split(",")[0].strip()
        try:
            first_ms = eval_int_expr(first_raw)
            if first_ms > 50:
                errors.append(f"{rel}: `WAIT_GONE_STEPS_MS[0]` = {first_ms}ms > 50ms budget")
        except ValueError as exc:
            errors.append(f"{rel}: invalid `WAIT_GONE_STEPS_MS[0]` ({exc})")

    return errors


def _extract_balanced_call_args(text: str, fn_name: str) -> list[str] | None:
    """Extract top-level comma-separated args from `fn_name(...)` respecting nested parens."""
    m = re.search(rf"\b{re.escape(fn_name)}\s*\(", text)
    if not m:
        return None
    i = m.end()
    depth = 1
    args: list[str] = []
    cur: list[str] = []
    while i < len(text) and depth > 0:
        ch = text[i]
        if ch == "(":
            depth += 1
            cur.append(ch)
        elif ch == ")":
            depth -= 1
            if depth == 0:
                arg = "".join(cur).strip()
                if arg:
                    args.append(arg)
                break
            cur.append(ch)
        elif ch == "," and depth == 1:
            args.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
        i += 1
    return args if depth == 0 else None


def check_terminal_env(text: str, rel: str = "crates/otto-ide/src/terminal_env.rs") -> list[str]:
    """Guard non-blocking login-shell env (`await_shell = false`) on session spawn."""
    prod = text.split("#[cfg(test)]", 1)[0]
    args = _extract_balanced_call_args(prod, "build_effective_env_with_loaded_opts")
    if args is None:
        return [f"{rel}: missing `build_effective_env_with_loaded_opts(...)` call"]
    # Signature: (pool, secrets, target, env_name, await_shell, is_root)
    if len(args) < 5 or args[4] != "false":
        actual = args[4] if len(args) >= 5 else "<missing>"
        return [
            f"{rel}: `build_effective_env_with_loaded_opts` must pass `await_shell = false` "
            f"(got {actual!r})"
        ]
    return []


def _extract_balanced_fn_body(text: str, fn_sig_re: str) -> str | None:
    """Extract the brace-balanced body of the first function matching `fn_sig_re`."""
    m = re.search(fn_sig_re, text)
    if not m:
        return None
    brace = text.find("{", m.end())
    if brace == -1:
        return None
    i = brace + 1
    depth = 1
    while i < len(text) and depth > 0:
        ch = text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return text[brace + 1 : i]
        i += 1
    return None


def check_usage_ingestion(text: str, rel: str = "crates/otto-usage/src/ingestion.rs") -> list[str]:
    """Guard `SqliteSynchronous::Normal` and no unconditional `PRAGMA quick_check` in `open()`."""
    errors: list[str] = []
    prod = text.split("#[cfg(test)]", 1)[0]
    if "SqliteSynchronous::Normal" not in prod:
        errors.append(f"{rel}: must configure `SqliteSynchronous::Normal` on usage journal")
    if "SqliteSynchronous::Full" in prod:
        errors.append(f"{rel}: `SqliteSynchronous::Full` regresses commit latency by ~57x")

    open_body = _extract_balanced_fn_body(prod, r"\bpub\s+async\s+fn\s+open\b")
    if open_body is None:
        errors.append(f"{rel}: missing `pub async fn open`")
    else:
        # Strip line comments before scanning the `open()` body for executable quick_check calls.
        open_code = "\n".join(re.sub(r"//.*", "", ln) for ln in open_body.splitlines())
        if re.search(r"PRAGMA\s+quick_check|run_quick_check\s*\(", open_code, re.I):
            errors.append(
                f"{rel}: `open()` must not unconditionally run `PRAGMA quick_check` on healthy boot"
            )
    return errors


def check_vt100_rewrap(text: str, rel: str = "vendor/vt100/src/grid.rs") -> list[str]:
    val, err = _extract_const(text, "LIVE_REWRAP_SCROLLBACK_ROWS", rel)
    if err:
        return [err]
    assert val is not None
    if val <= 0 or val > 512:
        return [f"{rel}: `LIVE_REWRAP_SCROLLBACK_ROWS` = {val} (must be in 1..=512)"]
    return []


def check_ws_snapshot_concurrency(text: str, rel: str = "crates/otto-sessions/src/ws.rs") -> list[str]:
    val, err = _extract_const(text, "SNAPSHOT_CONCURRENCY", rel)
    if err:
        return [err]
    assert val is not None
    if val < 12:
        return [f"{rel}: `SNAPSHOT_CONCURRENCY` = {val} (must be >= 12)"]
    return []


def check_terminal_svelte(text: str, rel: str = "ui/src/lib/components/Terminal.svelte") -> list[str]:
    # Strip line comments to avoid matching doc comments.
    code = "\n".join(re.sub(r"//.*", "", ln) for ln in text.splitlines())
    if re.search(r"\bconnect\s*\(\s*\{\s*view\s*:\s*true\s*\}\s*\)", code):
        return [
            f"{rel}: hardcoded `connect({{ view: true }})` traps dormant sessions; "
            "use `connect({ view: !resumeOnOpen })`"
        ]
    return []


def check_guest_reconnect(text: str, rel: str = "ui/src/lib/components/guestReconnect.ts") -> list[str]:
    val, err = _extract_const(text, "LOCAL_RECONNECT_INITIAL_MS", rel)
    if err:
        return [err]
    assert val is not None
    if val > 150:
        return [f"{rel}: `LOCAL_RECONNECT_INITIAL_MS` = {val}ms (must be <= 150ms)"]
    return []


def check_term_park(text: str, rel: str = "ui/src/lib/components/termPark.ts") -> list[str]:
    errors: list[str] = []
    budget, err = _extract_const(text, "RUNTIME_PARK_BUDGET_BYTES", rel)
    if err:
        errors.append(err)
    elif budget is not None and budget < 64 * 1024 * 1024:
        errors.append(f"{rel}: `RUNTIME_PARK_BUDGET_BYTES` = {budget} (must be >= 64 MiB)")

    cell_bytes, err = _extract_const(text, "RUNTIME_PARK_CELL_BYTES", rel)
    if err:
        errors.append(err)
    elif cell_bytes is not None and cell_bytes > 24:
        errors.append(f"{rel}: `RUNTIME_PARK_CELL_BYTES` = {cell_bytes} (must be <= 24)")

    cap, err = _extract_const(text, "RUNTIME_PARK_CAP", rel)
    if err:
        errors.append(err)
    elif cap is not None and cap < 12:
        errors.append(f"{rel}: `RUNTIME_PARK_CAP` = {cap} (must be >= 12)")

    return errors


def check_keep_alive(text: str, rel: str = "ui/src/shell/keepAlive.svelte.ts") -> list[str]:
    val, err = _extract_const(text, "KEEP_ALIVE_CAP", rel)
    if err:
        return [err]
    assert val is not None
    if val < 12:
        return [f"{rel}: `KEEP_ALIVE_CAP` = {val} (must be >= 12)"]
    return []


def check_keychain_cache(text: str, rel: str = "crates/otto-keychain/src/lib.rs") -> list[str]:
    """Guard CachingSecretStore 15-min TTL (>= 900s) and single-flight coalescing."""
    errors: list[str] = []
    prod = text.split("#[cfg(test)]", 1)[0]
    m = re.search(
        r"const\s+DEFAULT_CACHE_TTL\s*:\s*Duration\s*=\s*Duration::from_secs\(([^)]+)\)\s*;",
        prod,
    )
    if not m:
        errors.append(f"{rel}: missing `DEFAULT_CACHE_TTL: Duration = Duration::from_secs(...)`")
    else:
        try:
            secs = eval_int_expr(m.group(1))
            if secs < 900:
                errors.append(f"{rel}: `DEFAULT_CACHE_TTL` = {secs}s (must be >= 900s)")
        except ValueError as exc:
            errors.append(f"{rel}: could not parse `DEFAULT_CACHE_TTL` ({exc})")
    if not re.search(r"\b(?:in_flight|inflight)\s*:", prod) or "Condvar" not in prod:
        errors.append(f"{rel}: CachingSecretStore must retain single-flight `inflight` + `Condvar` coalescing")
    return errors


def check_insights_caches(text: str, rel: str = "crates/otto-insights/src/lib.rs") -> list[str]:
    """Guard Insights LRU cap (>= 256) and report_page cache (>= 16) against Belady thrashing."""
    errors: list[str] = []
    summary_cap, err = _extract_const(text, "SUMMARY_PREVIEW_CACHE_CAP", rel)
    if err:
        errors.append(err)
    elif summary_cap is not None and summary_cap < 256:
        errors.append(f"{rel}: `SUMMARY_PREVIEW_CACHE_CAP` = {summary_cap} (must be >= 256)")

    page_cap, err = _extract_const(text, "REPORT_PAGE_CACHE_CAP", rel)
    if err:
        errors.append(err)
    elif page_cap is not None and page_cap < 16:
        errors.append(f"{rel}: `REPORT_PAGE_CACHE_CAP` = {page_cap} (must be >= 16)")
    return errors


def check_transcript_tail_cooldown(
    text: str, rel: str = "crates/otto-server/src/transcript_tail.rs"
) -> list[str]:
    """Guard oversize invalidation cooldown in transcript_tail.rs against 700ms refetch storms."""
    prod = text.split("#[cfg(test)]", 1)[0]
    m = re.search(
        r"const\s+OVERSIZE_COOLDOWN\s*:\s*Duration\s*=\s*Duration::from_secs\(([^)]+)\)\s*;",
        prod,
    )
    if not m:
        return [f"{rel}: missing `OVERSIZE_COOLDOWN: Duration = Duration::from_secs(...)`"]
    try:
        secs = eval_int_expr(m.group(1))
        if secs < 2:
            return [f"{rel}: `OVERSIZE_COOLDOWN` = {secs}s (must be >= 2s)"]
    except ValueError as exc:
        return [f"{rel}: could not parse `OVERSIZE_COOLDOWN` ({exc})"]
    return []


def check_idle_cache_janitor(text: str, rel: str = "crates/otto-server/src/boot/tasks.rs") -> list[str]:
    """Guard 5-min idle-cache RSS janitor spawn in daemon boot tasks."""
    prod = text.split("#[cfg(test)]", 1)[0]
    if "fn spawn_idle_cache_janitor" not in prod or "spawn_idle_cache_janitor(" not in prod:
        return [f"{rel}: missing `spawn_idle_cache_janitor` definition or boot wiring"]
    return []


def check_md_cache(text: str, rel: str = "ui/src/lib/md.ts") -> list[str]:
    """Guard bounded LRU createMdCache memoization in global lib/md.ts."""
    if "createMdCache(" not in text:
        return [f"{rel}: must memoize `renderMarkdownGfm`/`renderMarkdown` via `createMdCache(...)`"]
    return []


def check_db_query_settings(
    text: str, rel: str = "ui/src/modules/database/query-settings.ts"
) -> list[str]:
    """Guard auto-refresh tick against firing SQL queries while database slot is hidden."""
    if not re.search(r"router\.module\s*!==\s*['\"]database['\"]", text):
        return [f"{rel}: `refreshTick` must gate auto-refresh when `router.module !== 'database'`"]
    return []


PAGE_ACTIVE_REQUIRED_FILES: tuple[str, ...] = (
    "ui/src/modules/agents/conversation/ConversationView.svelte",
    "ui/src/modules/kubernetes/MetricsView.svelte",
    "ui/src/modules/kubernetes/WorkloadPods.svelte",
    "ui/src/modules/ide/dbwatch/IdeDbWatchPanel.svelte",
    "ui/src/modules/ide/editor/IdeDiskChangedBanner.svelte",
    "ui/src/modules/workflows/runs/RunsInbox.svelte",
    "ui/src/modules/ide/IdeProjectTree.svelte",
    "ui/src/modules/ide/IdeRunPanel.svelte",
    "ui/src/modules/database/ResultsGrid.svelte",
    "ui/src/modules/home/ActionReceipts.svelte",
)


def check_keep_alive_page_active_guards(texts: dict[str, str]) -> list[str]:
    """Ensure kept-alive module pollers/watchers pause via `usePageActive()` while hidden."""
    errors: list[str] = []
    for rel in PAGE_ACTIVE_REQUIRED_FILES:
        text = texts.get(rel)
        if text is None:
            errors.append(f"{rel}: file missing for `usePageActive` guard")
            continue
        if "usePageActive(" not in text:
            errors.append(f"{rel}: must pause background polling/timers via `usePageActive()` while hidden")
    return errors


def check_db_snapshot_schemas(
    text: str, rel: str = "ui/src/lib/stores/database/connections.svelte.ts"
) -> list[str]:
    val, err = _extract_const(text, "MAX_SNAPSHOT_SCHEMAS", rel)
    if err:
        return [err]
    assert val is not None
    if val < 16:
        return [f"{rel}: `MAX_SNAPSHOT_SCHEMAS` = {val} (must be >= 16)"]
    return []


def check_git_graph_cache(text: str, rel: str = "ui/src/modules/git/graph-cache.ts") -> list[str]:
    val, err = _extract_const(text, "MAX_REPOS", rel)
    if err:
        return [err]
    assert val is not None
    if val < 12:
        return [f"{rel}: `MAX_REPOS` = {val} (must be >= 12)"]
    return []


def check_page_slot_visibility(
    slot_text: str,
    app_text: str,
    slot_rel: str = "ui/src/shell/PageSlot.svelte",
    app_rel: str = "ui/src/shell/App.svelte",
) -> list[str]:
    """Guard `.page-slot.inactive` layout-preserving `visibility: hidden` (never `display: none`)."""
    errors: list[str] = []
    if "class:inactive" not in slot_text:
        errors.append(f"{slot_rel}: must toggle `class:inactive` on `.page-slot`")
    if re.search(r"(?<![A-Za-z0-9_-])hidden\s*=\s*\{", slot_text):
        errors.append(
            f"{slot_rel}: must NOT use `hidden={{...}}` (triggers `display: none` layout thrash)"
        )

    rule_m = re.search(r"\.page-slot\.inactive[^{]*\{([^}]*)\}", app_text, re.S)
    if not rule_m:
        errors.append(f"{app_rel}: missing `.page-slot.inactive {{ ... }}` CSS rule")
    else:
        body = rule_m.group(1)
        if not re.search(r"\bvisibility\s*:\s*hidden\b", body):
            errors.append(f"{app_rel}: `.page-slot.inactive` must set `visibility: hidden`")
        if re.search(r"\bdisplay\s*:\s*none\b", body):
            errors.append(
                f"{app_rel}: `.page-slot.inactive` must NOT use `display: none` (destroys xterm/CodeMirror layout)"
            )
    return errors


def check_state_raw_stores(texts: dict[str, str]) -> list[str]:
    """Ensure wholesale-replaced store datasets remain `$state.raw` (no deep proxy regression)."""
    errors: list[str] = []
    for rel, fields in STATE_RAW_REQUIRED:
        text = texts.get(rel)
        if text is None:
            errors.append(f"{rel}: file missing for `$state.raw` guard")
            continue
        for field in fields:
            raw_pat = re.compile(
                rf"(?:^|\n)\s*(?:private\s+|public\s+)?{re.escape(field)}\b[^=\n]*=\s*\$state\.raw\b"
            )
            if not raw_pat.search(text):
                errors.append(
                    f"{rel}: field `{field}` must use `$state.raw(...)` to avoid deep-proxy overhead"
                )
    return errors


def check_static_ratchets(root: Path) -> tuple[int, list[str]]:
    def _read(rel: str) -> str | None:
        p = root / rel
        return p.read_text(encoding="utf-8") if p.is_file() else None

    errors: list[str] = []
    checks_run = 0

    single_file_checks = (
        ("apps/desktop/src-tauri/src/supervisor.rs", check_supervisor),
        ("crates/otto-ide/src/terminal_env.rs", check_terminal_env),
        ("crates/otto-usage/src/ingestion.rs", check_usage_ingestion),
        ("vendor/vt100/src/grid.rs", check_vt100_rewrap),
        ("crates/otto-sessions/src/ws.rs", check_ws_snapshot_concurrency),
        ("ui/src/lib/components/Terminal.svelte", check_terminal_svelte),
        ("ui/src/lib/components/guestReconnect.ts", check_guest_reconnect),
        ("ui/src/lib/components/termPark.ts", check_term_park),
        ("ui/src/shell/keepAlive.svelte.ts", check_keep_alive),
        ("ui/src/lib/stores/database/connections.svelte.ts", check_db_snapshot_schemas),
        ("ui/src/modules/git/graph-cache.ts", check_git_graph_cache),
        ("crates/otto-keychain/src/lib.rs", check_keychain_cache),
        ("crates/otto-insights/src/lib.rs", check_insights_caches),
        ("crates/otto-server/src/transcript_tail.rs", check_transcript_tail_cooldown),
        ("crates/otto-server/src/boot/tasks.rs", check_idle_cache_janitor),
        ("ui/src/lib/md.ts", check_md_cache),
        ("ui/src/modules/database/query-settings.ts", check_db_query_settings),
    )
    for rel, fn in single_file_checks:
        checks_run += 1
        text = _read(rel)
        if text is None:
            errors.append(f"{rel}: missing required file")
        else:
            errors.extend(fn(text, rel))

    checks_run += 1
    slot_text = _read("ui/src/shell/PageSlot.svelte")
    app_text = _read("ui/src/shell/App.svelte")
    if slot_text is None:
        errors.append("ui/src/shell/PageSlot.svelte: missing required file")
    elif app_text is None:
        errors.append("ui/src/shell/App.svelte: missing required file")
    else:
        errors.extend(check_page_slot_visibility(slot_text, app_text))

    checks_run += 1
    store_texts: dict[str, str] = {}
    for rel, _ in STATE_RAW_REQUIRED:
        txt = _read(rel)
        if txt is not None:
            store_texts[rel] = txt
    errors.extend(check_state_raw_stores(store_texts))

    checks_run += 1
    page_active_texts: dict[str, str] = {}
    for rel in PAGE_ACTIVE_REQUIRED_FILES:
        txt = _read(rel)
        if txt is not None:
            page_active_texts[rel] = txt
    errors.extend(check_keep_alive_page_active_guards(page_active_texts))

    return checks_run, errors


def select_guards(args: argparse.Namespace) -> list[str]:
    if args.only:
        return list(dict.fromkeys(args.only))
    if args.all or (not args.sqlite and not args.static):
        return list(ALL_GUARDS)
    selected: list[str] = []
    if args.sqlite:
        selected.append("sqlite-plans")
    if args.static:
        selected.append("static-ratchets")
    return selected


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    parser = argparse.ArgumentParser(description="Run Tier A deterministic performance regression guards.")
    parser.add_argument("--all", action="store_true", help="Run all Tier A guards (default).")
    parser.add_argument("--sqlite", action="store_true", help="Run SQLite migration + EXPLAIN QUERY PLAN guards.")
    parser.add_argument("--static", action="store_true", help="Run cross-stack static constant/AST ratchets.")
    parser.add_argument("--only", nargs="+", choices=ALL_GUARDS, help="Run only named guard(s).")
    args = parser.parse_args(argv)
    guards = select_guards(args)

    t0 = time.perf_counter()
    errors: list[str] = []

    if "sqlite-plans" in guards:
        ts = time.perf_counter()
        n_queries, errs = check_sqlite_plans(root)
        ms = (time.perf_counter() - ts) * 1000.0
        if errs:
            errors.extend(errs)
        else:
            print(
                f"perf-guards: sqlite-plans ok ({n_queries} queries, "
                f"{len(DROPPED_DUPLICATE_INDEXES)} dropped-index bans, {ms:.0f}ms)"
            )

    if "static-ratchets" in guards:
        ts = time.perf_counter()
        n_checks, errs = check_static_ratchets(root)
        ms = (time.perf_counter() - ts) * 1000.0
        if errs:
            errors.extend(errs)
        else:
            n_fields = sum(len(fs) for _, fs in STATE_RAW_REQUIRED)
            print(
                f"perf-guards: static-ratchets ok ({n_checks} ratchets, "
                f"{n_fields} $state.raw fields, {ms:.0f}ms)"
            )

    total_ms = (time.perf_counter() - t0) * 1000.0
    if errors:
        for err in errors:
            print(f"::error::perf-guards: {err}", file=sys.stderr)
        return 1

    print(f"perf-guards: ALL OK ({total_ms:.0f}ms)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
