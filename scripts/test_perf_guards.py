#!/usr/bin/env python3
"""Unit tests for scripts/perf-guards.py.

Proves every Tier A guard FAILS on a simulated regression and PASSES on the
real repository tree.
"""

from __future__ import annotations

import importlib.util
import sqlite3
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("perf_guards", Path(__file__).with_name("perf-guards.py"))
assert SPEC and SPEC.loader
mod = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mod)


class PerfGuardsSqliteTests(unittest.TestCase):
    def _migrated_conn(self) -> sqlite3.Connection:
        return mod.apply_migrations(mod.ROOT / "crates/otto-state/migrations")

    def test_detects_reintroduced_duplicate_index(self) -> None:
        conn = self._migrated_conn()
        try:
            self.assertEqual(mod.check_sqlite_connection(conn), [])
            conn.execute("CREATE INDEX idx_vault_links_src ON vault_links(vault_id, src_path)")
            errs = mod.check_sqlite_connection(conn)
            self.assertTrue(
                any("idx_vault_links_src" in e for e in errs),
                f"expected reintroduced index failure, got: {errs}",
            )
        finally:
            conn.close()

    def test_detects_full_table_scan_regression(self) -> None:
        conn = self._migrated_conn()
        try:
            conn.execute("DROP INDEX idx_workflow_runs_wf_active")
            errs = mod.check_sqlite_connection(conn)
            self.assertTrue(
                any("workflow_active_runs" in e and ("SCAN" in e or "idx_workflow_runs_wf_active" in e) for e in errs),
                f"expected SCAN / missing index failure, got: {errs}",
            )
        finally:
            conn.close()

    def test_detects_temp_btree_regression(self) -> None:
        conn = self._migrated_conn()
        try:
            conn.execute("DROP INDEX idx_workflow_runs_ws_started_id")
            errs = mod.check_sqlite_connection(conn)
            self.assertTrue(
                any("workflow_run_search_unfiltered" in e and ("TEMP B-TREE" in e or "SCAN" in e) for e in errs),
                f"expected TEMP B-TREE / SCAN failure, got: {errs}",
            )
        finally:
            conn.close()

    def test_detects_dropped_vault_expression_index(self) -> None:
        conn = self._migrated_conn()
        try:
            conn.execute("DROP INDEX idx_vault_notes_fm_status")
            errs = mod.check_sqlite_connection(conn)
            self.assertTrue(
                any("vault_status" in e for e in errs),
                f"expected vault_status regression failure, got: {errs}",
            )
        finally:
            conn.close()

    def test_detects_dropped_0302_indexes(self) -> None:
        for idx, query_name in (
            ("idx_product_stories_created", "product_stories_list"),
            ("idx_product_analyses_running", "product_analyses_running"),
            ("idx_pr_reviews_running", "pr_reviews_running"),
            ("idx_pr_reviews_live_agents", "pr_reviews_orphaned_agents"),
            ("idx_media_3d_jobs_ws_created", "media_3d_jobs_ws"),
        ):
            conn = self._migrated_conn()
            try:
                conn.execute(f"DROP INDEX {idx}")
                errs = mod.check_sqlite_connection(conn)
                self.assertTrue(
                    any(query_name in e for e in errs),
                    f"dropping {idx} should fail {query_name}, got: {errs}",
                )
            finally:
                conn.close()


class PerfGuardsStaticRatchetTests(unittest.TestCase):
    def test_supervisor_ratchet(self) -> None:
        good = """
        fn install() { let _ = prewarm_binary(&tmp); }
        fn stop() { Command::new("launchctl").args(["bootout", &t]); }
        const WAIT_GONE_STEPS_MS: &[u64] = &[10, 15, 25, 35, 50];
        struct SwapInProgressGuard;
        fn enter_swap() { let _g = SwapInProgressGuard::enter(); }
        fn can_fast_return_healthy(healthy: bool, fast_check: Option<bool>) -> bool {
            healthy && fast_check == Some(false)
        }
        """
        self.assertEqual(mod.check_supervisor(good), [])

        # Regression 1: bootout before prewarm
        bad_order = """
        fn stop() { Command::new("launchctl").args(["bootout", &t]); }
        fn install() { let _ = prewarm_binary(&tmp); }
        const WAIT_GONE_STEPS_MS: &[u64] = &[10, 50];
        struct SwapInProgressGuard;
        fn enter_swap() { let _g = SwapInProgressGuard::enter(); }
        fn can_fast_return_healthy(healthy: bool, fast_check: Option<bool>) -> bool {
            healthy && fast_check == Some(false)
        }
        """
        self.assertTrue(any("BEFORE" in e for e in mod.check_supervisor(bad_order)))

        # Regression 2: slow initial poll (>50ms)
        bad_poll = good.replace("&[10, 15, 25, 35, 50]", "&[200, 500]")
        self.assertTrue(any("WAIT_GONE_STEPS_MS" in e for e in mod.check_supervisor(bad_poll)))

        # Regression 3: false-healthy fast return
        bad_fast = good.replace("healthy && fast_check == Some(false)", "healthy")
        self.assertTrue(any("can_fast_return_healthy" in e for e in mod.check_supervisor(bad_fast)))

        # Regression 4: missing SwapInProgressGuard
        bad_guard = good.replace("SwapInProgressGuard", "OtherGuard")
        self.assertTrue(any("SwapInProgressGuard" in e for e in mod.check_supervisor(bad_guard)))

    def test_terminal_env_ratchet(self) -> None:
        good = "ctx.ide().environments.build_effective_env_with_loaded_opts(&ctx.pool(), ctx.secrets(), &t, None, false, r).await"
        bad = "ctx.ide().environments.build_effective_env_with_loaded_opts(&ctx.pool(), ctx.secrets(), &t, None, true, r).await"
        self.assertEqual(mod.check_terminal_env(good), [])
        self.assertTrue(any("await_shell = false" in e for e in mod.check_terminal_env(bad)))

    def test_usage_ingestion_ratchet(self) -> None:
        good = """
        impl Store {
            pub async fn open(p: &Path) -> Result<Self> {
                let opts = SqliteConnectOptions::new().synchronous(SqliteSynchronous::Normal);
                // skips PRAGMA quick_check on healthy boot
                Ok(Self { opts })
            }
            async fn run_quick_check(pool: &SqlitePool) {
                let _ = sqlx::query_scalar("PRAGMA quick_check");
            }
        }
        """
        self.assertEqual(mod.check_usage_ingestion(good), [])

        bad_sync = good.replace("SqliteSynchronous::Normal", "SqliteSynchronous::Full")
        self.assertTrue(any("SqliteSynchronous" in e for e in mod.check_usage_ingestion(bad_sync)))

        bad_qc = good.replace("// skips PRAGMA quick_check on healthy boot", 'sqlx::query_scalar("PRAGMA quick_check");')
        self.assertTrue(any("PRAGMA quick_check" in e for e in mod.check_usage_ingestion(bad_qc)))

    def test_vt100_and_ws_ratchets(self) -> None:
        self.assertEqual(mod.check_vt100_rewrap("const LIVE_REWRAP_SCROLLBACK_ROWS: usize = 200;"), [])
        self.assertTrue(mod.check_vt100_rewrap("const LIVE_REWRAP_SCROLLBACK_ROWS: usize = 4000;"))

        self.assertEqual(mod.check_ws_snapshot_concurrency("const SNAPSHOT_CONCURRENCY: usize = 12;"), [])
        self.assertTrue(mod.check_ws_snapshot_concurrency("const SNAPSHOT_CONCURRENCY: usize = 4;"))

    def test_terminal_and_reconnect_ratchets(self) -> None:
        self.assertEqual(mod.check_terminal_svelte("connect({ view: !resumeOnOpen });"), [])
        self.assertTrue(mod.check_terminal_svelte("connect({ view: true });"))

        self.assertEqual(mod.check_guest_reconnect("export const LOCAL_RECONNECT_INITIAL_MS = 100;"), [])
        self.assertTrue(mod.check_guest_reconnect("export const LOCAL_RECONNECT_INITIAL_MS = 500;"))

    def test_term_park_ratchet(self) -> None:
        good = """
        export const RUNTIME_PARK_CAP = 12;
        export const RUNTIME_PARK_CELL_BYTES = 16;
        export const RUNTIME_PARK_BUDGET_BYTES = 64 * 1024 * 1024;
        """
        self.assertEqual(mod.check_term_park(good), [])
        self.assertTrue(mod.check_term_park(good.replace("64 * 1024 * 1024", "16 * 1024 * 1024")))
        self.assertTrue(mod.check_term_park(good.replace("= 16;", "= 48;")))
        self.assertTrue(mod.check_term_park(good.replace("= 12;", "= 6;")))

    def test_keep_alive_db_and_git_caps(self) -> None:
        self.assertEqual(mod.check_keep_alive("export const KEEP_ALIVE_CAP = 12;"), [])
        self.assertTrue(mod.check_keep_alive("export const KEEP_ALIVE_CAP = 8;"))

        self.assertEqual(mod.check_db_snapshot_schemas("const MAX_SNAPSHOT_SCHEMAS = 24;"), [])
        self.assertTrue(mod.check_db_snapshot_schemas("const MAX_SNAPSHOT_SCHEMAS = 3;"))

        self.assertEqual(mod.check_git_graph_cache("const MAX_REPOS = 12;"), [])
        self.assertTrue(mod.check_git_graph_cache("const MAX_REPOS = 2;"))

    def test_wave4_and_wave5_ratchets(self) -> None:
        kc_ok = """
        pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
        pub struct CachingSecretStore { inflight: Mutex<HashSet<String>>, flight_done: Condvar }
        """
        self.assertEqual(mod.check_keychain_cache(kc_ok), [])
        self.assertTrue(mod.check_keychain_cache(kc_ok.replace("15 * 60", "60")))
        self.assertTrue(mod.check_keychain_cache(kc_ok.replace("Condvar", "AtomicBool")))

        ins_ok = """
        const SUMMARY_PREVIEW_CACHE_CAP: usize = 512;
        const REPORT_PAGE_CACHE_CAP: usize = 32;
        """
        self.assertEqual(mod.check_insights_caches(ins_ok), [])
        self.assertTrue(mod.check_insights_caches(ins_ok.replace("512", "64")))
        self.assertTrue(mod.check_insights_caches(ins_ok.replace("32", "4")))

        self.assertEqual(
            mod.check_transcript_tail_cooldown("pub const OVERSIZE_COOLDOWN: Duration = Duration::from_secs(4);"),
            [],
        )
        self.assertTrue(
            mod.check_transcript_tail_cooldown("pub const OVERSIZE_COOLDOWN: Duration = Duration::from_secs(0);")
        )

        jan_ok = "bg.keep(AbortOnDrop(spawn_idle_cache_janitor(ctx)));\nfn spawn_idle_cache_janitor(ctx: &ServerCtx) {}"
        self.assertEqual(mod.check_idle_cache_janitor(jan_ok), [])
        self.assertTrue(mod.check_idle_cache_janitor("fn other() {}"))

        self.assertEqual(mod.check_md_cache("const gfmCache = createMdCache(fn, opts);"), [])
        self.assertTrue(mod.check_md_cache("export function renderMarkdownGfm(md: string) { return md; }"))

        self.assertEqual(
            mod.check_db_query_settings("const hidden = document.hidden || router.module !== 'database';"),
            [],
        )
        self.assertTrue(mod.check_db_query_settings("const hidden = document.hidden;"))

        pa_texts = {rel: "const isPageActive = usePageActive();" for rel in mod.PAGE_ACTIVE_REQUIRED_FILES}
        self.assertEqual(mod.check_keep_alive_page_active_guards(pa_texts), [])
        first_rel = mod.PAGE_ACTIVE_REQUIRED_FILES[0]
        pa_texts[first_rel] = "const active = true;"
        errs = mod.check_keep_alive_page_active_guards(pa_texts)
        self.assertEqual(len(errs), 1)
        self.assertIn(first_rel, errs[0])

    def test_page_slot_visibility_ratchet(self) -> None:
        slot_ok = '<div class="page-slot" class:inactive={!active} aria-hidden={!active || undefined} inert={!active || undefined}><Page /></div>'
        app_ok = ".content > :global(.page-slot.inactive) { position: absolute; visibility: hidden; pointer-events: none; }"
        self.assertEqual(mod.check_page_slot_visibility(slot_ok, app_ok), [])

        slot_bad = '<div class="page-slot" hidden={!active}><Page /></div>'
        self.assertTrue(mod.check_page_slot_visibility(slot_bad, app_ok))

        app_bad = ".content > :global(.page-slot.inactive) { display: none; }"
        self.assertTrue(mod.check_page_slot_visibility(slot_ok, app_bad))

    def test_state_raw_store_ratchet(self) -> None:
        texts: dict[str, str] = {}
        for rel, fields in mod.STATE_RAW_REQUIRED:
            texts[rel] = "\n".join(f"  {f}: unknown[] = $state.raw([]);" for f in fields)
        self.assertEqual(mod.check_state_raw_stores(texts), [])

        # Regress one field to deep `$state([])`
        first_rel, first_fields = mod.STATE_RAW_REQUIRED[0]
        texts[first_rel] = texts[first_rel].replace("$state.raw([])", "$state([])", 1)
        errs = mod.check_state_raw_stores(texts)
        self.assertEqual(len(errs), 1)
        self.assertIn(first_fields[0], errs[0])

    def test_live_repo_passes_all_tier_a_guards(self) -> None:
        self.assertEqual(mod.main(["--all"]), 0)


if __name__ == "__main__":
    unittest.main()
