import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  computeAnchoredPlacement,
  effectiveCssZoom,
  measureNaturalPanelSize,
  placeAnchored,
} from '../src/lib/anchorPlace.ts';
import { safeJsonClone, safeJsonParseResult } from '../src/lib/safeJson.ts';
import { groupOf, profileAllows, profileTools } from '../src/lib/mcpProfiles.ts';
import { workspaceCommandScope, SCRATCH_WORKSPACE_ID } from '../src/lib/stores/sessionScope.ts';
import { sweepIds } from '../src/lib/stores/tabSweep.ts';
import { conflictHead } from '../src/modules/design-hall/versionRows.ts';
import { groupPrs } from '../src/modules/git/pr-query.ts';
import { byRunningTime, runningCount } from '../src/modules/database/process-list.ts';
import { orderedSections } from '../src/modules/connections/connectionRows.ts';
import { loadSource } from './sourceHarness.ts';
import type { ConnectionSection, DesignVersion, McpToolGroup, PrSummary } from '../src/lib/api/types';

describe('Step 0.2: anchorPlace zoom-safe clamping & unconstrained re-measurement', () => {
  test('computeAnchoredPlacement converts viewport coords accurately when zoom > 1 (1.25x & 1.5x)', () => {
    for (const zoom of [1.25, 1.5, 2]) {
      const vw = 1200;
      const vh = 750;
      // Anchor near bottom-right edge in viewport pixels
      const anchor = { top: 680, bottom: 716, left: 1080, right: 1180 };
      // Panel size in local zoomed CSS pixels
      const panel = { width: 280, height: 420 };
      const placed = computeAnchoredPlacement(anchor, panel, { width: vw, height: vh }, {
        prefer: 'below',
        align: 'start',
        gap: 6,
        margin: 8,
        zoom,
      });

      const cssVw = vw / zoom;
      const cssVh = vh / zoom;
      const renderedH = Math.min(panel.height, placed.maxH);
      assert.ok(placed.left >= 8, `zoom=${zoom}: left=${placed.left} must be >= 8`);
      assert.ok(placed.top >= 8, `zoom=${zoom}: top=${placed.top} must be >= 8`);
      assert.ok(placed.left + panel.width <= cssVw - 8 + 1e-6, `zoom=${zoom}: right edge exceeds zoomed viewport`);
      assert.ok(placed.top + renderedH <= cssVh - 8 + 1e-6, `zoom=${zoom}: bottom edge exceeds zoomed viewport`);
      // And in physical viewport pixels, rendered box stays strictly inside [0, vw] x [0, vh]
      assert.ok((placed.left + panel.width) * zoom <= vw - 8 * zoom + 1e-6);
      assert.ok((placed.top + renderedH) * zoom <= vh - 8 * zoom + 1e-6);
    }
  });

  test('computeAnchoredPlacement works accurately when zoom < 1 (0.75x)', () => {
    const zoom = 0.75;
    const vw = 900;
    const vh = 600;
    const anchor = { top: 30, bottom: 54, left: 750, right: 840 };
    const panel = { width: 320, height: 240 };
    const placed = computeAnchoredPlacement(anchor, panel, { width: vw, height: vh }, {
      prefer: 'below',
      align: 'start',
      gap: 6,
      margin: 8,
      zoom,
    });
    // In zoomed CSS coords: anchor.left = 750 / 0.75 = 1000, vw/zoom = 1200 -> 1000 + 320 > 1192 -> clamped to 872
    assert.equal(placed.left, vw / zoom - 8 - panel.width);
    assert.equal(placed.top, anchor.bottom / zoom + 6);
  });

  test('effectiveCssZoom detects currentCSSZoom and ancestor computed zoom chains', () => {
    assert.equal(effectiveCssZoom(null), 1);
    assert.equal(effectiveCssZoom({ currentCSSZoom: 1.4 } as unknown as Element), 1.4);

    const mod = loadSource(
      new URL('../src/lib/anchorPlace.ts', import.meta.url),
      {},
      {
        window: { innerWidth: 1000, innerHeight: 800 },
        getComputedStyle: (el: { _zoom?: string; _dir?: string }) => ({
          direction: el?._dir ?? 'ltr',
          zoom: el?._zoom ?? '1',
        }),
      },
    );
    const root = { _zoom: '125%', parentElement: null };
    const child = { _zoom: '1.2', parentElement: root };
    const z = mod.effectiveCssZoom(child) as number;
    assert.ok(Math.abs(z - 1.5) < 1e-9, `expected 1.25 * 1.2 = 1.5, got ${z}`);
  });

  test('measureNaturalPanelSize clears constraining maxHeight during measurement and restores it afterwards', () => {
    const style = { maxHeight: '140px', maxBlockSize: '' };
    let observedMaxHeightDuringRead = '';
    const panel = {
      style,
      offsetWidth: 260,
      get offsetHeight() {
        return style.maxHeight === 'none' ? 380 : 140;
      },
      get scrollHeight() {
        observedMaxHeightDuringRead = style.maxHeight;
        // Simulate flex-child scroller where parent scrollHeight is truncated while maxHeight is active
        return style.maxHeight === 'none' ? 380 : 140;
      },
    } as unknown as HTMLElement;

    const size = measureNaturalPanelSize(panel);
    assert.equal(observedMaxHeightDuringRead, 'none');
    assert.deepEqual(size, { width: 260, height: 380 });
    assert.equal(style.maxHeight, '140px', 'original inline maxHeight must be restored');
  });

  test('placeAnchored re-measures unconstrained height & applies detected zoom', () => {
    const mod = loadSource(
      new URL('../src/lib/anchorPlace.ts', import.meta.url),
      {},
      {
        window: { innerWidth: 1000, innerHeight: 750 },
        getComputedStyle: () => ({ direction: 'ltr', zoom: '1' }),
      },
    );
    const anchor = {
      getBoundingClientRect: () => ({ top: 100, bottom: 130, left: 200, right: 320 }),
    };
    const style = { maxHeight: '120px', maxBlockSize: '' };
    const panel = {
      currentCSSZoom: 1.25,
      style,
      offsetWidth: 240,
      get offsetHeight() { return style.maxHeight === 'none' ? 320 : 120; },
      get scrollHeight() { return style.maxHeight === 'none' ? 320 : 120; },
    };
    const placed = mod.placeAnchored(anchor, panel, { prefer: 'below', align: 'start', gap: 6 }) as {
      top: number;
      left: number;
      maxH: number;
    };
    assert.equal(style.maxHeight, '120px');
    // cssVh = 750 / 1.25 = 600, aBottom = 130 / 1.25 = 104, roomBelow = 600 - 104 - 6 - 8 = 482
    assert.equal(placed.top, 104 + 6);
    assert.equal(placed.left, 200 / 1.25);
    assert.equal(placed.maxH, 482);
    assert.equal(typeof placeAnchored, 'function');
  });
});

describe('Swarm 2: zero bare JSON.parse( in ui/src/**/*.{ts,svelte} outside safeJson.ts', () => {
  test('every TypeScript and Svelte file under ui/src/ routes JSON parsing through safeJson.ts', () => {
    const srcRoot = fileURLToPath(new URL('../src', import.meta.url));
    const violations: string[] = [];

    function stripCommentsAndStrings(code: string): string {
      return code
        .replace(/\/\*[\s\S]*?\*\//g, ' ')
        .replace(/<!--[\s\S]*?-->/g, ' ')
        .replace(/\/\/[^\n]*/g, ' ')
        .replace(/'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"/g, '""');
    }

    function walk(dir: string): void {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const full = join(dir, entry.name);
        if (entry.isDirectory()) {
          walk(full);
          continue;
        }
        if (!entry.name.endsWith('.ts') && !entry.name.endsWith('.svelte')) continue;
        const rel = relative(srcRoot, full).replace(/\\/g, '/');
        if (rel === 'lib/safeJson.ts') continue;
        const raw = readFileSync(full, 'utf8');
        const cleaned = stripCommentsAndStrings(raw);
        if (/\bJSON\.parse\s*\(/.test(cleaned)) {
          violations.push(`src/${rel}`);
        }
      }
    }

    walk(srcRoot);
    assert.deepEqual(
      violations,
      [],
      `Expected ZERO raw JSON.parse( calls outside safeJson.ts, found in: ${violations.join(', ')}`,
    );
  });

  test('safeJsonClone deep-clones JSON values and falls back cleanly on non-serializable values', () => {
    const src = { a: 1, nested: { list: [1, 2, 3] } };
    const cloned = safeJsonClone(src);
    assert.deepEqual(cloned, src);
    assert.notEqual(cloned, src);
    assert.notEqual(cloned.nested, src.nested);
    assert.notEqual(cloned.nested.list, src.nested.list);

    const cyclic: Record<string, unknown> = {};
    cyclic.self = cyclic;
    assert.equal(safeJsonClone(cyclic), cyclic);

    const bad = safeJsonParseResult('{bad');
    assert.equal(bad.ok, false);
  });
});

describe('Swarm 1 & 2: O(N) & algorithmic correctness regressions', () => {
  test('mcpProfiles groupOf / profileAllows / profileTools handle exact, prefix, include, and exclude', () => {
    const groups: McpToolGroup[] = [
      { id: 'git', label: 'Git', description: '', tools: ['git_status', 'git_diff'], prefixes: ['git_'] },
      { id: 'db', label: 'DB', description: '', tools: ['db_query', 'db_tables'], prefixes: ['db_'] },
    ];
    assert.equal(groupOf(groups, 'otto.git_status')?.id, 'git');
    assert.equal(groupOf(groups, 'otto_db_explain')?.id, 'db');
    assert.equal(groupOf(groups, 'unknown_tool'), undefined);

    const p = {
      all_tools: false,
      groups: ['git'],
      include_tools: ['otto.db_query', 'custom_extra'],
      exclude_tools: ['otto_git_diff'],
    };
    assert.equal(profileAllows(groups, p, 'git_status'), true);
    assert.equal(profileAllows(groups, p, 'git_diff'), false);
    assert.equal(profileAllows(groups, p, 'db_query'), true);
    assert.equal(profileAllows(groups, p, 'db_tables'), false);
    assert.deepEqual(profileTools(groups, p), ['git_status', 'db_query', 'custom_extra']);
  });

  test('groupPrs partitions PRs in a single pass preserving exact ordering', () => {
    const mk = (n: number, draft = false): PrSummary =>
      ({ number: n, title: `PR ${n}`, draft } as unknown as PrSummary);
    const list = [mk(1, true), mk(2, false), mk(3, true), mk(4, false)];
    const mixed = groupPrs(list, (p) => Boolean(p.draft));
    assert.equal(mixed.length, 2);
    assert.deepEqual(mixed[0].items.map((p) => p.number), [1, 3]);
    assert.deepEqual(mixed[1].items.map((p) => p.number), [2, 4]);

    const none = groupPrs(list, () => false);
    assert.equal(none.length, 1);
    assert.equal(none[0].id, 'all');
    assert.deepEqual(none[0].items.map((p) => p.number), [1, 2, 3, 4]);

    const all = groupPrs(list, () => true);
    assert.equal(all.length, 1);
    assert.equal(all[0].id, 'needs');
  });

  test('conflictHead picks explicit head_version_id or highest main seq in O(N)', () => {
    const mk = (id: string, branch: string, seq: number): DesignVersion =>
      ({ id, branch, seq } as unknown as DesignVersion);
    const recent = [mk('v1', 'main', 1), mk('v4', 'variant', 99), mk('v3', 'main', 3), mk('v2', 'main', 2)];
    assert.equal(conflictHead({ artifact: { head_version_id: null }, head: null }, recent)?.id, 'v3');
    assert.equal(conflictHead({ artifact: { head_version_id: 'v2' }, head: null }, recent)?.id, 'v2');
  });

  test('process-list runningCount and byRunningTime place running queries first by descending duration', () => {
    const rows = [
      { id: '1', state: 'Sleep', seconds: 500, user: 'u', host: 'h', db: 'd', query: '' },
      { id: '2', state: 'executing', seconds: 12, user: 'u', host: 'h', db: 'd', query: 'SELECT 1' },
      { id: '3', state: 'Daemon', seconds: 900, user: 'u', host: 'h', db: 'd', query: '' },
      { id: '4', state: 'Sending data', seconds: 45, user: 'u', host: 'h', db: 'd', query: 'SELECT 2' },
    ];
    assert.equal(runningCount('mysql', rows), 2);
    assert.deepEqual(
      byRunningTime('mysql', rows).map((r) => r.id),
      ['4', '2', '3', '1'],
    );
  });

  test('orderedSections orders nested sections by parent, position, then name', () => {
    const sections: ConnectionSection[] = [
      { id: 'c2', workspace_id: 'w', parent_id: 'p1', name: 'Beta', position: 0, scope: 'workspace', created_by: '', created_at: '' },
      { id: 'p2', workspace_id: 'w', parent_id: null, name: 'Prod', position: 2, scope: 'workspace', created_by: '', created_at: '' },
      { id: 'p1', workspace_id: 'w', parent_id: null, name: 'Dev', position: 1, scope: 'workspace', created_by: '', created_at: '' },
      { id: 'c1', workspace_id: 'w', parent_id: 'p1', name: 'Alpha', position: 0, scope: 'workspace', created_by: '', created_at: '' },
    ];
    assert.deepEqual(orderedSections(sections).map((s) => s.id), ['p1', 'c1', 'c2', 'p2']);
  });

  test('workspaceCommandScope & sweepIds deduplicate and filter via Set accurately', () => {
    const sessions = [
      { id: 's1', workspace_id: 'w1' },
      { id: 's2', workspace_id: SCRATCH_WORKSPACE_ID },
      { id: 's3', workspace_id: SCRATCH_WORKSPACE_ID },
    ];
    assert.deepEqual(
      workspaceCommandScope(sessions, 'w1', ['s3']).map((s) => s.id),
      ['s1', 's3'],
    );
    assert.deepEqual(sweepIds(['a', '__db', 'b', 'a'], ['b', 'c', 't1'], ['t1']), ['a', 'b', 'c']);
  });
});
