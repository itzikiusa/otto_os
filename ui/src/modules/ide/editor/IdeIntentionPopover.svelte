<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  // GoLand / IntelliJ `⌥⏎` Intention & Quick-Fix Popover with Live `- / +` Diff Preview
  // AND 4-Mode Dependency Update Preview on manifest files (`go.mod`, `pom.xml`, etc.).
  // Deterministic fixes apply concrete code edits in `<5ms` (undoable with `⌘Z`), never forcing Agent!
  // The language server's own actions come grouped: Fixes, then Refactor, then Source.
  import { tick } from 'svelte';
  import { placeAnchored, type AnchorPlacement } from '../../../lib/anchorPlace';
  import Icon from '../../../lib/components/Icon.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { extractGoBuildTagsFromSource } from '../../../lib/goBuildTags';
  import { detectManifestEcosystem, executeIdeDepAction, type IdeDepItem } from '../../../lib/components/cm-ide-deps';
  import { previewConcreteEdits, type IdeConcreteTextEdit, type IdeQuickFixAction } from '../../../lib/components/cm-ide-quickfix';
  import type { ClientDiagQuickFix } from '../../../lib/components/cm-ide-semantic';
  import type { PooledLspAction } from '../../../lib/components/cm-ide-lsp-actions';
  import { plural } from '../../../lib/plural';
  import { getRepoGoBuildTags } from '../store/ideRepoTestAndBuildTags';
  import { ide } from '../ideStore.svelte';
  import type { IdeCodeAction } from '../store/ideTypes';

  interface Props {
    filePath: string;
    root: string;
    connectionId?: string | null;
    projectFolders?: string[];
    docText: string;
    line: number;
    col: number;
    anchorX: number;
    anchorY: number;
    readOnly: boolean;
    clientFixes: ClientDiagQuickFix[];
    deterministicFixes: IdeQuickFixAction[];
    serverActions: IdeCodeAction[];
    manifestDep?: IdeDepItem | null;
    allManifestDeps?: IdeDepItem[];
    /** Opened by a refactoring chord that matched several server actions, or none: the Refactor rows only. */
    refactorOnly?: boolean;
    onapplyclientfix: (fix: ClientDiagQuickFix) => void;
    onapplyedits: (edits: IdeConcreteTextEdit[]) => void;
    /** A dependency action rewrote the manifest on disk: reload the tab from it. */
    onfilewritten: () => void;
    onapplyserveraction: (act: IdeCodeAction) => void;
    onrename: () => void;
    onfindusages: () => void;
    onformat: () => void;
    onaskagent: () => void;
    onclose: () => void;
  }

  let {
    filePath, root, connectionId = null, projectFolders = [], docText, line, anchorX, anchorY, readOnly,
    clientFixes, deterministicFixes, serverActions, manifestDep = null, allManifestDeps = [], refactorOnly = false,
    onapplyclientfix, onapplyedits, onfilewritten, onapplyserveraction,
    onrename, onfindusages, onformat, onaskagent, onclose,
  }: Props = $props();

  interface IntentionRow {
    id: string;
    label: string;
    hint?: string;
    kind: 'fix' | 'dep' | 'refactor' | 'source' | 'agent';
    disabled?: boolean;
    /** A server refactor or source action: its preview loads when the row is highlighted. */
    lspAction?: PooledLspAction;
    previewMinus?: string[];
    previewPlus?: string[];
    previewNote?: string;
    /** Lazy preview builder invoked only when this row is the activeRow. */
    buildPreview?: () => { before: string[]; after: string[]; note?: string };
    run: () => void;
  }

  const GROUP_LABELS: Partial<Record<IntentionRow['kind'], string>> = { fix: 'Fixes', refactor: 'Refactor', source: 'Source' };

  const eco = $derived(detectManifestEcosystem(filePath));
  const returnFocusEl =
    typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
  let anchorEl = $state<HTMLSpanElement | null>(null);
  let pos = $state<AnchorPlacement>({ left: 12, top: 12, maxH: 340 });
  let maxW = $state(560);

  function closePopover(restoreFocus = true): void {
    onclose();
    if (restoreFocus && returnFocusEl?.isConnected) returnFocusEl.focus({ preventScroll: true });
  }

  // A phone stacks the preview (the one phone signal, not a private width).
  const stacked = $derived(viewport.isPhone);

  function updatePlacement(): void {
    if (typeof window === 'undefined' || !anchorEl || !popEl) return;
    maxW = Math.min(560, Math.max(260, window.innerWidth - 16));
    pos = placeAnchored(anchorEl, popEl, { prefer: 'below', align: 'start', gap: 4 });
  }

  function splitPreview(edits: IdeConcreteTextEdit[]): { before: string[]; after: string[] } {
    return previewConcreteEdits(docText, edits);
  }

  function sliceLinesFromText(text: string, startLine: number, endLine: number): string[] {
    const from = Math.max(1, startLine);
    const to = Math.max(from, endLine);
    const out: string[] = [];
    let curLine = 1;
    let pos = 0;
    const len = text.length;
    while (pos <= len && curLine <= to) {
      const nl = text.indexOf('\n', pos);
      const rawEnd = nl === -1 ? len : nl;
      const lineEnd = rawEnd > pos && text.charCodeAt(rawEnd - 1) === 13 ? rawEnd - 1 : rawEnd;
      if (curLine >= from) out.push(text.slice(pos, lineEnd));
      if (nl === -1) break;
      pos = nl + 1;
      curLine++;
    }
    return out;
  }

  function clientFixPreview(qf: ClientDiagQuickFix): { before: string[]; after: string[] } {
    if (qf.edits?.length) return splitPreview(qf.edits);
    const slice = sliceLinesFromText(docText, qf.line, qf.endLine);
    if (qf.deleteLine) return { before: slice, after: [] };
    return { before: slice, after: qf.replacement != null ? qf.replacement.split('\n') : slice };
  }

  function runDepAction(action: string, dep?: IdeDepItem | null, version?: string | null): void {
    closePopover(true);
    void executeIdeDepAction({ root, connectionId, projectFolders, path: filePath, content: docText, action, dep, version, deps: allManifestDeps }).then((res) => {
      if (res.updated_content && res.updated_content !== docText) onfilewritten();
    });
  }

  // Server action previews, by row id, resolved the first time a row is highlighted.
  let lspPreviews = $state<Record<string, { before: string[]; after: string[]; note?: string }>>({});

  function lspRow(sa: IdeCodeAction, act: PooledLspAction): IntentionRow {
    const p = lspPreviews[`srv-${sa.id}`];
    return {
      id: `srv-${sa.id}`, label: sa.title, kind: act.group === 'fix' ? 'fix' : act.group === 'source' ? 'source' : 'refactor', disabled: readOnly, lspAction: act,
      previewMinus: p?.before ?? [], previewPlus: p?.after ?? [], previewNote: p ? p.note : 'Loading preview…',
      run: () => { onapplyserveraction(sa); closePopover(true); },
    };
  }

  $effect(() => {
    const row = activeRow;
    const act = row?.lspAction;
    if (!row || !act || lspPreviews[row.id]) return;
    const id = row.id;
    if (!act.edits) {
      lspPreviews[id] = { before: [], after: [], note: 'The language server makes this change' };
      return;
    }
    lspPreviews[id] = { before: [], after: [], note: 'Loading preview…' };
    void act.edits().then((edits) => {
      const resolvedTarget = ide.resolvePath(filePath);
      const mine: typeof edits = [];
      const otherPaths = new Set<string>();
      for (let i = 0; i < edits.length; i++) {
        const e = edits[i];
        if (ide.resolvePath(e.path) === resolvedTarget) mine.push(e);
        else otherPaths.add(e.path);
      }
      const others = otherPaths.size;
      const p = mine.length ? splitPreview(mine) : { before: [], after: [] };
      lspPreviews[id] = { ...p, note: others ? `Also changes ${plural(others, 'other file')}, shown before it applies` : edits.length ? undefined : 'Nothing to change here' };
    }).catch((e) => { lspPreviews[id] = { before: [], after: [], note: e instanceof Error && e.message ? e.message : 'No preview available' }; });
  });

  const rows = $derived.by((): IntentionRow[] => {
    const out: IntentionRow[] = [];
    const serverRefactors: IntentionRow[] = [];
    const serverSources: IntentionRow[] = [];
    if (filePath.toLowerCase().endsWith('.go')) {
      const fileTags = extractGoBuildTagsFromSource(docText);
      const activeTags = getRepoGoBuildTags(ide, filePath);
      const activeTagSet = new Set(activeTags);
      const missingTags = fileTags.filter((t) => !activeTagSet.has(t));
      if (missingTags.length > 0) {
        const nextTags = [...activeTags, ...missingTags];
        out.push({
          id: `go-enable-tags-${missingTags.join(',')}`,
          label: `Enable Go build tag: ${missingTags.join(', ')}`,
          hint: 'Quick Fix',
          kind: 'fix',
          previewMinus: [activeTags.length > 0 ? `-tags=${activeTags.join(',')}` : '# No Go build tags active'],
          previewPlus: [`-tags=${nextTags.join(',')}`],
          previewNote: 'Enables build tag for gopls diagnostics, navigation, Run, and Debug in this repository',
          run: () => {
            closePopover(true);
            void ide.setRepoGoBuildTags(filePath, nextTags);
          },
        });
      }
    }
    if (eco) {
      if (manifestDep) {
        const d = manifestDep;
        const patchVer = d.vulnerabilities?.find((v) => v.fixed_version)?.fixed_version ?? d.latest_patch ?? null;
        if (patchVer && patchVer !== d.current_version && patchVer !== d.latest_version) {
          out.push({
            id: `dep-patch-${d.name}`,
            label: `Update ${d.name} to patched version ${patchVer}`,
            hint: 'Patch',
            kind: 'dep',
            disabled: readOnly,
            previewMinus: [`${d.name} ${d.current_version}`],
            previewPlus: [`${d.name} ${patchVer}`],
            previewNote: d.vulnerabilities?.length ? `Fixes ${d.vulnerabilities[0].id}: ${d.vulnerabilities[0].summary}` : `Safe patch upgrade in ${filePath.split('/').pop()}`,
            run: () => runDepAction('update_one', d, patchVer),
          });
        }
        if (d.latest_version && d.latest_version !== d.current_version) {
          out.push({
            id: `dep-up-${d.name}`,
            label: `Update ${d.name} to latest version ${d.latest_version}`,
            hint: 'Quick Fix',
            kind: 'dep',
            disabled: readOnly,
            previewMinus: [`${d.name} ${d.current_version}`],
            previewPlus: [`${d.name} ${d.latest_version}`],
            previewNote: d.vulnerabilities?.length ? `Fixes ${d.vulnerabilities[0].id}: ${d.vulnerabilities[0].summary}` : `Updates single dependency in ${filePath.split('/').pop()}`,
            run: () => runDepAction('update_one', d, d.latest_version),
          });
        }
      }
      out.push(
        {
          id: 'dep-update-direct-latest',
          label: 'Update direct dependencies to latest versions',
          kind: 'dep',
          disabled: readOnly,
          previewMinus: ['# Direct dependencies (current versions)'],
          previewPlus: [eco === 'go' ? 'go get <direct>@latest && go mod tidy' : 'Upgrade direct dependencies to latest minor/major releases'],
          previewNote: 'Mode 1/4: Upgrades direct dependencies to latest versions',
          run: () => runDepAction('update_direct_latest'),
        },
        {
          id: 'dep-update-direct-patch',
          label: 'Update direct dependencies to patched versions',
          kind: 'dep',
          disabled: readOnly,
          previewMinus: ['# Direct dependencies (current patch)'],
          previewPlus: [eco === 'go' ? 'go get -u=patch <direct> && go mod tidy' : 'Upgrade direct dependencies to latest patch releases only'],
          previewNote: 'Mode 2/4: Conservative patch-only bump for direct dependencies',
          run: () => runDepAction('update_direct_patch'),
        },
        {
          id: 'dep-update-all-latest',
          label: 'Update all dependencies to latest versions',
          kind: 'dep',
          disabled: readOnly,
          previewMinus: ['# All direct & indirect dependency pins'],
          previewPlus: [eco === 'go' ? 'go get -u ./... && go mod tidy' : eco === 'maven' ? 'mvn versions:use-latest-releases' : 'Upgrade all dependencies to latest compatible releases'],
          previewNote: 'Mode 3/4: Upgrades every dependency in this manifest to latest',
          run: () => runDepAction('update_all_latest'),
        },
        {
          id: 'dep-update-all-patch',
          label: 'Update all dependencies to patched versions',
          kind: 'dep',
          disabled: readOnly,
          previewMinus: ['# All direct & indirect dependency pins (patch)'],
          previewPlus: [eco === 'go' ? 'go get -u=patch ./... && go mod tidy' : 'Upgrade all dependencies to latest patch versions'],
          previewNote: 'Mode 4/4: Conservative patch-only bump across entire manifest',
          run: () => runDepAction('update_all_patch'),
        },
      );
      if (eco === 'go' && manifestDep) {
        const d = manifestDep;
        out.push({
          id: `dep-why-${d.name}`,
          label: `go mod why -m ${d.name}`,
          kind: 'dep',
          previewMinus: [],
          previewPlus: [`go mod why -m ${d.name}`],
          previewNote: 'Explains shortest import chain requiring this Go module',
          run: () => runDepAction('why', d),
        });
      }
      out.push(
        {
          id: 'dep-tidy-sync',
          label: eco === 'go' ? 'Run go mod tidy' : eco === 'maven' ? 'Sync / Reload Maven Project' : eco === 'gradle' ? 'Sync Gradle Project' : 'Sync Project Dependencies',
          kind: 'dep',
          disabled: readOnly,
          previewMinus: ['# Unsynced / unused module graph entries'],
          previewPlus: [eco === 'go' ? 'go mod tidy' : 'Re-resolves lockfile and workspace classpath'],
          previewNote: eco === 'go'
            ? 'May download dependencies, change go.mod and create or update go.sum. Preview in Terminal with go mod tidy -diff.'
            : 'Synchronizes dependency graph and lockfile',
          run: () => runDepAction(eco === 'go' ? 'tidy' : eco === 'maven' ? 'maven_sync' : eco === 'gradle' ? 'gradle_sync' : 'sync'),
        },
        {
          id: 'dep-vuln-check',
          label: 'Scan manifest for known CVEs',
          kind: 'dep',
          previewMinus: [],
          previewPlus: ['OSV advisory & vulnerability inspection across pinned versions'],
          previewNote: 'Audits dependencies against security advisories via /ide/deps/inspect',
          run: () => runDepAction('vuln_scan'),
        },
      );
    }

    const seenLabels = new Set<string>(out.map((r) => r.label));
    // Server actions first: the language server's own fixes lead the list (runFetchCodeActions ranks them).
    for (const sa of serverActions) {
      if (sa.lsp?.group === 'fix' && sa.is_preferred) {
        const row = lspRow(sa, sa.lsp);
        out.unshift(row); // a preferred fix whose edit is fetched on demand (the Jenkinsfile digest pin) leads
        seenLabels.add(row.label);
        continue;
      }
      if (sa.lsp) {
        const row = lspRow(sa, sa.lsp);
        if (sa.lsp.group === 'fix') {
          out.push(row);
          seenLabels.add(row.label);
        } else {
          (sa.lsp.group === 'source' ? serverSources : serverRefactors).push(row);
        }
        continue;
      }
      const sEdits = (sa as IdeCodeAction & { edits?: IdeConcreteTextEdit[] }).edits;
      if (!sEdits?.length && !sa.replacement_content) continue;
      if (seenLabels.has(sa.title)) continue;
      seenLabels.add(sa.title);
      out.push({
        id: `srv-${sa.id}`,
        label: sa.title,
        // A server fix's title already says where it comes from ("ESLint: …"): the title takes the room.
        hint: sa.id.startsWith('lsp-') ? (sa.is_preferred ? 'Preferred' : undefined) : 'Quick Fix',
        kind: 'fix',
        disabled: readOnly,
        buildPreview: () => (sEdits?.length ? splitPreview(sEdits) : { before: [`Line ${line}`], after: [sa.edit_preview ?? 'Apply server code action'] }),
        run: () => {
          if (sEdits?.length) onapplyedits(sEdits);
          else onapplyserveraction(sa);
          closePopover(true);
        },
      });
    }

    for (const [idx, qf] of clientFixes.entries()) {
      if (seenLabels.has(qf.title)) continue;
      seenLabels.add(qf.title);
      out.push({
        id: `cf-${idx}-${qf.title}`,
        label: qf.title,
        hint: 'Quick Fix',
        kind: 'fix',
        disabled: readOnly,
        buildPreview: () => clientFixPreview(qf),
        run: () => { onapplyclientfix(qf); closePopover(true); },
      });
    }

    for (const df of deterministicFixes) {
      if (seenLabels.has(df.title)) continue;
      seenLabels.add(df.title);
      out.push({
        id: df.id,
        label: df.title,
        hint: df.isPreferred ? 'Preferred' : 'Intention',
        kind: 'fix',
        disabled: readOnly,
        buildPreview: () => splitPreview(df.edits),
        run: () => { onapplyedits(df.edits); closePopover(true); },
      });
    }

    out.push(
      ...serverRefactors,
      { id: 'ref-rename', label: 'Rename symbol…', hint: '⇧F6', kind: 'refactor', disabled: readOnly, previewMinus: [], previewPlus: [], previewNote: 'Workspace-wide symbol rename with preview', run: () => { closePopover(true); onrename(); } },
      { id: 'ref-usages', label: 'Find usages', hint: '⌥F7', kind: 'refactor', previewMinus: [], previewPlus: [], previewNote: 'Search all references across workspace', run: () => { closePopover(true); onfindusages(); } },
      ...serverSources,
      { id: 'ref-format', label: 'Reformat code', hint: '⌥⌘L', kind: 'source', disabled: readOnly, previewMinus: [], previewPlus: [], previewNote: 'Format current file with language formatter', run: () => { closePopover(true); onformat(); } },
      { id: 'ask-agent', label: 'Ask Agent to fix…', hint: '⌘I', kind: 'agent', previewMinus: [], previewPlus: [], previewNote: 'Optional: open inline AI assistant on current line', run: () => { closePopover(true); onaskagent(); } },
    );
    return refactorOnly ? out.filter((r) => r.kind === 'refactor') : out;
  });

  let selectedIdx = $state(0);
  const activeRow = $derived(rows[Math.min(selectedIdx, Math.max(0, rows.length - 1))] ?? null);
  const lazyPreviewCache = new Map<string, { docText: string; before: string[]; after: string[]; note?: string }>();
  const activePreview = $derived.by(() => {
    const row = activeRow;
    if (!row) return null;
    if (row.buildPreview) {
      const hit = lazyPreviewCache.get(row.id);
      if (hit && hit.docText === docText) {
        return { minus: hit.before, plus: hit.after, note: hit.note ?? row.previewNote };
      }
      const built = row.buildPreview();
      lazyPreviewCache.set(row.id, { docText, ...built });
      return { minus: built.before, plus: built.after, note: built.note ?? row.previewNote };
    }
    return {
      minus: row.previewMinus ?? [],
      plus: row.previewPlus ?? [],
      note: row.previewNote,
    };
  });

  let popEl = $state<HTMLDivElement | null>(null);
  let listEl = $state<HTMLDivElement | null>(null);

  function scrollSelectedIntoView(): void {
    void tick().then(() => {
      listEl?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
    });
  }

  function handleKeydown(e: KeyboardEvent): void {
    // The ⌥⏎ that opened the popover reaches this window listener too once the popover
    // mounts within that event: it must not run the first row.
    if (e.altKey || e.metaKey || e.ctrlKey) return;
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closePopover(true); }
    else if (e.key === 'ArrowDown') { e.preventDefault(); selectedIdx = (selectedIdx + 1) % Math.max(1, rows.length); scrollSelectedIntoView(); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); selectedIdx = (selectedIdx - 1 + rows.length) % Math.max(1, rows.length); scrollSelectedIntoView(); }
    else if (e.key === 'Enter' && !isImeComposing(e) && activeRow && !activeRow.disabled) { e.preventDefault(); activeRow.run(); }
  }

  $effect(() => {
    const el = popEl;
    if (!el) return;
    void tick().then(() => el.focus({ preventScroll: true }));
  });

  $effect(() => {
    void anchorX;
    void anchorY;
    void rows.length;
    void tick().then(() => updatePlacement());
  });

  $effect(() => {
    const onResize = (): void => updatePlacement();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  });
</script>

<svelte:window onkeydown={handleKeydown} onmousedown={(e) => { if (popEl && !popEl.contains(e.target as Node)) closePopover(true); }} />

<span bind:this={anchorEl} class="ide-int-anchor" aria-hidden="true" style:left="{anchorX}px" style:top="{anchorY}px"></span>

<div
  bind:this={popEl}
  class="ide-intention-popover"
  role="dialog"
  aria-label="Context Actions and Quick Fixes"
  tabindex="-1"
  style:left="{pos.left}px"
  style:top="{pos.top}px"
  style:max-inline-size="{maxW}px"
  style:max-block-size="{Math.min(stacked ? 480 : 340, pos.maxH)}px"
  data-testid="ide-intention-popover"
  data-dep-popover={eco ? 'true' : undefined}
>
  {#if eco}<span class="sr-only" data-testid="ide-dep-intention-popover"></span>{/if}
  <div bind:this={listEl} class="ide-int-list" role="listbox" aria-label="Available actions">
    {#each rows as row, idx (row.id)}
      {#if row.kind === 'agent' || (idx > 0 && rows[idx - 1].kind !== row.kind && row.kind !== 'dep')}
        <div class="ide-int-divider" role="separator"></div>
      {/if}
      {#if GROUP_LABELS[row.kind] && rows[idx - 1]?.kind !== row.kind}
        <div class="ide-int-group" aria-hidden="true">{GROUP_LABELS[row.kind]}</div>
      {/if}
      <button
        type="button"
        role="option"
        aria-selected={idx === selectedIdx}
        class="ide-int-item"
        class:active={idx === selectedIdx}
        class:is-agent={row.kind === 'agent'}
        disabled={row.disabled}
        onmouseenter={() => (selectedIdx = idx)}
        onclick={() => row.run()}
        data-testid="ide-intention-option"
      >
        <Icon name={row.kind === 'fix' ? 'bulb' : row.kind === 'dep' ? 'refresh' : row.kind === 'agent' ? 'sparkle' : row.kind === 'source' ? 'format' : 'edit'} size={13} />
        <span class="ide-int-label">{row.label}</span>
        {#if row.hint}<span class="ide-int-hint">{row.hint}</span>{/if}
      </button>
    {/each}
  </div>

  {#if activePreview && (activePreview.minus.length > 0 || activePreview.plus.length > 0 || activePreview.note)}
    <div class="ide-int-preview" dir="ltr" data-testid="ide-intention-preview">
      <div class="ide-int-prev-head">Preview</div>
      {#if activePreview.note}<div class="ide-int-prev-note">{activePreview.note}</div>{/if}
      {#each activePreview.minus as m, i (`m-${i}`)}
        <div class="ide-int-diff is-minus">- {m}</div>
      {/each}
      {#each activePreview.plus as p, i (`p-${i}`)}
        <div class="ide-int-diff is-plus">+ {p}</div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .sr-only { position: absolute; inline-size: 1px; block-size: 1px; overflow: hidden; clip: rect(0, 0, 0, 0); }
  .ide-int-anchor { position: fixed; inline-size: 0; block-size: 0; pointer-events: none; }
  .ide-intention-popover {
    position: fixed; z-index: var(--z-popover); display: flex; align-items: stretch;
    background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-m);
    box-shadow: var(--glass-shadow); overflow: hidden; outline: none;
  }
  .ide-int-list { display: flex; flex-direction: column; padding: var(--sp-2); min-inline-size: 250px; overflow-y: auto; }
  .ide-int-divider { block-size: 1px; background: var(--border); margin-block: var(--sp-1); flex-shrink: 0; }
  .ide-int-group { padding: 2px var(--sp-3); font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); flex-shrink: 0; }
  .ide-int-item {
    display: flex; align-items: center; gap: var(--sp-2); padding: 4px var(--sp-3);
    background: transparent; border: none; border-radius: var(--radius-s);
    color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer;
  }
  .ide-int-item.active, .ide-int-item:hover:not(:disabled) { background: var(--accent-soft); color: var(--accent-text); }
  .ide-int-item.is-agent { color: var(--text-dim); }
  .ide-int-item:disabled { opacity: var(--disabled-opacity); cursor: default; }
  /* A long title (ESLint: Disable prefer-const for the entire file) wraps rather than cut. */
  .ide-int-label { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; }
  .ide-int-hint { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); flex-shrink: 0; }
  .ide-int-preview {
    display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-3);
    inline-size: 270px; border-inline-start: 1px solid var(--border); background: var(--bg);
    overflow: auto; font-family: var(--font-mono); font-size: var(--fs-xs);
  }
  .ide-int-prev-head { font-family: var(--font-ui); font-weight: 600; color: var(--text-dim); margin-block-end: var(--sp-1); }
  .ide-int-prev-note { font-family: var(--font-ui); color: var(--text); margin-block-end: var(--sp-2); white-space: normal; }
  .ide-int-diff { padding: 2px var(--sp-2); border-radius: var(--radius-s); white-space: pre-wrap; word-break: break-all; }
  .ide-int-diff.is-minus { background: var(--danger-soft); color: var(--danger); }
  .ide-int-diff.is-plus { background: var(--success-soft); color: var(--success); }
  @media (max-width: 640px) {
    .ide-intention-popover { flex-direction: column; }
    .ide-int-list { min-inline-size: 0; flex: 1 1 auto; max-block-size: 60%; }
    .ide-int-preview {
      inline-size: auto; border-inline-start: none; border-block-start: 1px solid var(--border);
      flex: 0 1 auto; max-block-size: 40%;
    }
  }
</style>
