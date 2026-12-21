<script lang="ts">
  // One conflicted file: loads its segmented view, renders context verbatim
  // (dim) and each conflict as a ConflictHunk (A/B side + per-line picking).
  // Below the hunks sits a GitKraken-style OUTPUT pane: a live preview of the
  // recomposed file (context + chosen lines), with "conflict k of m" navigation
  // that scrolls the hunk list. When every conflict has a choice the file can
  // be "marked resolved" — we recompose the full file text and POST it.
  import { untrack } from 'svelte';
  import { scrollBehavior } from '../../lib/motion';
  import type { ConflictFile, ConflictSegment } from '../../lib/api/types';
  import { toastError } from '../../lib/toastError';
  import { git } from '../../lib/stores/git.svelte';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { router } from '../../lib/router.svelte';
  import { buildIdeRoute } from './gitQuickJump';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import ConflictHunk from './ConflictHunk.svelte';
  import { fileIsCrlf, markAction } from './conflictEdit';

  interface Props {
    repoId: string;
    path: string;
    /** Side labels for the A/B pickers (checked-out branch vs merge source). */
    oursLabel?: string;
    theirsLabel?: string;
    /** Short side names for the quick-pick pills (G-261). */
    oursName?: string;
    theirsName?: string;
    /** Previously saved per-hunk choices for this file (preserved across file switches). */
    initialChoices?: (string[] | null)[] | null;
    /** Report per-hunk choice updates up so switching files doesn't lose partial work. */
    onchoiceschange?: (choices: (string[] | null)[]) => void;
    /** Called once the file has been marked resolved on the daemon. */
    onresolved: (path: string) => void;
  }
  let {
    repoId,
    path,
    oursLabel = 'OURS',
    theirsLabel = 'THEIRS',
    oursName,
    theirsName,
    initialChoices = null,
    onchoiceschange,
    onresolved,
  }: Props = $props();

  // Replaced wholesale on load, never mutated: raw skips deep-proxying every
  // line of a lockfile-sized conflict.
  type LoadedConflictFile = ConflictFile & { worktree_fingerprint?: string | null };
  let file = $state.raw<LoadedConflictFile | null>(null);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let saving = $state(false);
  let staleOnDisk = $state(false);
  /** Bumped by Retry/Reload to re-run the load effect for the same file. */
  let reloadKey = $state(0);

  // Per-conflict chosen lines. Indexed by the conflict's ordinal position
  // among `conflict` segments (0-based). null = undecided.
  //
  // $state.raw, NOT $state: the values come from ConflictHunk as plain arrays
  // and setChoice's no-change guard compares them by IDENTITY. A deep proxy
  // would re-wrap the stored array, the guard would never match, and the
  // hunk's onresolve effect → setChoice → re-render cycle would spin until
  // Svelte aborts it (effect_update_depth_exceeded). The array is only ever
  // replaced wholesale, so raw loses nothing.
  let choices = $state.raw<(string[] | null)[]>([]);

  let loadedIdentity = '';
  let fileRenderEpoch = $state(0);
  let paneEl: HTMLDivElement | null = null;
  let loadSeq = 0;

  $effect(() => {
    // Re-load whenever the selected file changes (or the user triggers reload).
    const id = repoId;
    const p = path;
    const identity = `${id}\0${p}`;
    void reloadKey;
    const isSameFileReload = identity === loadedIdentity && untrack(() => file !== null);
    const saved = untrack(() => initialChoices);
    loadedIdentity = identity;
    const mine = ++loadSeq;
    loading = true;
    loadError = null;
    if (!isSameFileReload) {
      staleOnDisk = false;
      file = null;
      choices = [];
    }
    void git
      .getConflictFile(id, p)
      .then((f) => {
        if (mine !== loadSeq) return;
        file = f as LoadedConflictFile;
        staleOnDisk = false;
        fileRenderEpoch++;
        const conflictCount = f.segments.filter((s) => s.kind === 'conflict').length;
        if (!isSameFileReload && saved && saved.length === conflictCount) {
          choices = [...saved];
        } else {
          choices = new Array(conflictCount).fill(null);
          if (isSameFileReload) onchoiceschange?.(choices);
        }
        current = 0;
      })
      .catch((e) => {
        if (mine !== loadSeq) return;
        if (isSameFileReload) {
          toastError('Couldn’t reload conflict', e);
        } else {
          loadError = loadErrorText(e);
        }
      })
      .finally(() => {
        if (mine === loadSeq) loading = false;
      });
  });

  // Map a segment array index → its conflict ordinal (or -1 for context).
  function conflictOrdinal(segments: ConflictSegment[], segIdx: number): number {
    let ord = -1;
    for (let i = 0; i <= segIdx; i++) {
      if (segments[i].kind === 'conflict') ord++;
    }
    return ord;
  }

  const conflictCount = $derived(
    file ? file.segments.filter((s) => s.kind === 'conflict').length : 0
  );
  const decidedCount = $derived(choices.filter((c) => c !== null).length);
  const allDecided = $derived(conflictCount > 0 && decidedCount === conflictCount);
  /** Markable: every conflict decided (`compose`) — or a readable text file
   *  with NO markers left, fixed by hand (`keep`: stage its bytes as-is). A
   *  binary or absent working file is never markable: its segments are empty
   *  and the recomposition was `""` (S15-301) — it resolves by taking a side. */
  const mark = $derived(markAction(file, conflictCount, decidedCount));
  const canMark = $derived(mark !== null);
  /** The file's line endings, for hunks whose own sides can't tell (S15-308). */
  const crlfFile = $derived(file ? fileIsCrlf(file.segments) : false);

  function setChoice(ordinal: number, lines: string[] | null): void {
    if (choices[ordinal] === lines) return;
    const next = [...choices];
    next[ordinal] = lines;
    choices = next;
    onchoiceschange?.(next);
  }

  function openInIde(): void {
    const repo = git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId) ?? null;
    const route = buildIdeRoute(repo?.path, path);
    if (route) router.go(route);
  }

  // ── Conflict navigation (Output pane header + ⌥↓ / ⌥↑ unresolved jump) ─────
  // 0-based index of the "current" conflict; prev/next scroll its hunk into
  // view in the hunk list so long files stay navigable.
  let current = $state(0);
  let hunkEls: (HTMLElement | null)[] = $state([]);

  function goTo(ord: number): void {
    if (conflictCount === 0) return;
    const next = ((ord % conflictCount) + conflictCount) % conflictCount;
    current = next;
    hunkEls[next]?.scrollIntoView({ behavior: scrollBehavior(), block: 'center' });
  }

  function goToUnresolved(delta: 1 | -1): void {
    if (conflictCount === 0) return;
    for (let step = 1; step <= conflictCount; step++) {
      const idx = ((current + delta * step) % conflictCount + conflictCount) % conflictCount;
      if (choices[idx] === null) {
        goTo(idx);
        return;
      }
    }
    // Every hunk is decided — fall back to normal stepping.
    goTo(current + delta);
  }

  function isEditableTarget(target: EventTarget | null): boolean {
    const el = target as HTMLElement | null;
    if (!el) return false;
    const tag = el.tagName;
    return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || el.isContentEditable;
  }

  function onPaneKeydown(e: KeyboardEvent): void {
    if (!e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
    if (!paneEl || isEditableTarget(e.target)) return;
    const targetNode = e.target as Node | null;
    if (!paneEl.contains(document.activeElement) && !(targetNode && paneEl.contains(targetNode))) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      goToUnresolved(1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      goToUnresolved(-1);
    }
  }

  // ── Output preview ──────────────────────────────────────────────────────────
  let outputOpen = $state(true);

  type OutSeg =
    | { kind: 'context'; text: string }
    | { kind: 'resolved'; ord: number; text: string; deleted: boolean }
    | { kind: 'unresolved'; ord: number };

  /** The live recomposition shown in the Output pane: context verbatim, each
   *  conflict either its chosen lines or an explicit "unresolved" marker. */
  // Context segments are immutable per load: join each once, not on every
  // pick (a huge file re-joined all of its context per click).
  const joined = new WeakMap<object, string>();
  function contextText(seg: { lines: string[] }): string {
    let t = joined.get(seg);
    if (t === undefined) {
      t = seg.lines.join('\n');
      joined.set(seg, t);
    }
    return t;
  }
  const outputSegs = $derived.by((): OutSeg[] => {
    if (!file || !outputOpen) return [];
    const out: OutSeg[] = [];
    let ord = -1;
    for (const seg of file.segments) {
      if (seg.kind === 'context') {
        if (seg.lines.length > 0) out.push({ kind: 'context', text: contextText(seg) });
      } else {
        ord++;
        const choice = choices[ord];
        if (choice === null || choice === undefined) {
          out.push({ kind: 'unresolved', ord });
        } else {
          out.push({
            kind: 'resolved',
            ord,
            text: choice.join('\n'),
            deleted: choice.length === 0,
          });
        }
      }
    }
    return out;
  });

  /**
   * Recompose the full file text from the segments + the user's choices:
   * context segments contribute their lines verbatim; conflict segments
   * contribute the chosen lines. Lines are joined with "\n" and a trailing
   * newline is added (git's normalised file form).
   */
  function composeContent(): string {
    if (!file) return '';
    const out: string[] = [];
    let ord = -1;
    for (const seg of file.segments) {
      if (seg.kind === 'context') {
        out.push(...seg.lines);
      } else {
        ord++;
        out.push(...(choices[ord] ?? []));
      }
    }
    return out.length === 0 ? '' : out.join('\n') + (file.trailing_newline ? '\n' : '');
  }

  let destroyed = false;
  $effect(() => () => { destroyed = true; });
  async function takeSide(side: 'ours' | 'theirs' | 'keep' | 'delete', allowMarkers = false): Promise<void> {
    if (!file || saving || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetRepo = repoId, targetPath = path, targetFile = file;
    const deleting = side === 'delete' || (side === 'ours' && !targetFile.ours_present) || (side === 'theirs' && !targetFile.theirs_present);
    if (deleting && !await confirmer.ask(`Resolve ${targetPath} by deleting it?`, { title: 'Resolve as deleted', confirmLabel: 'Delete', danger: true })) return;
    if (saving || (typeof destroyed === 'boolean' && destroyed) || repoId !== targetRepo || path !== targetPath || !file) return;
    saving = true;
    let markersLeft = false;
    try {
      const expected_fingerprint = (targetFile as LoadedConflictFile).worktree_fingerprint;
      await api.post(`/repos/${encodeURIComponent(targetRepo)}/conflict/resolve`, { path: targetPath, side, expected_fingerprint, allow_markers: allowMarkers || undefined });
      if (!(typeof destroyed === 'boolean' && destroyed) && repoId === targetRepo && path === targetPath) onresolved(targetPath);
    } catch (e) {
      // G-262: the daemon refuses a stale file and leftover conflict markers.
      if ((typeof destroyed === 'boolean' && destroyed) || repoId !== targetRepo || path !== targetPath) return;
      markersLeft = /conflict markers/.test(loadErrorText(e));
      if (/changed on disk/.test(loadErrorText(e))) staleOnDisk = true;
      if (!markersLeft) toastError('Couldn’t resolve the file', e);
    } finally { saving = false; }
    if (markersLeft && await confirmer.ask(`${targetPath} still holds conflict markers (<<<<<<< or >>>>>>> lines). Mark it resolved anyway?`, { title: 'Conflict markers left', confirmLabel: 'Mark resolved anyway' })) {
      if (!(typeof destroyed === 'boolean' && destroyed) && repoId === targetRepo && path === targetPath) await takeSide(side, true);
    }
  }

  /** G-254: put git's conflict markers back (`checkout -m`), over hand edits. */
  async function restoreMarkers(): Promise<void> {
    if (saving || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetRepo = repoId, targetPath = path;
    if (!await confirmer.ask(`Your edits to ${targetPath} are replaced by git’s conflict markers.`, { title: 'Restore conflict markers?', confirmLabel: 'Restore', danger: true })) return;
    if (saving || (typeof destroyed === 'boolean' && destroyed) || repoId !== targetRepo || path !== targetPath) return;
    try {
      await api.post(`/repos/${encodeURIComponent(targetRepo)}/conflict/restore`, { path: targetPath });
      if (!(typeof destroyed === 'boolean' && destroyed) && repoId === targetRepo && path === targetPath) reloadKey++;
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t restore the conflict', e);
    }
  }

  async function reloadFromDisk(skipConfirm = false): Promise<void> {
    const targetRepo = repoId, targetPath = path;
    if (!skipConfirm && choices.some((c) => c !== null)) {
      const ok = await confirmer.ask('Reload from disk and discard your conflict choices for this file?', {
        title: 'Discard conflict choices?', confirmLabel: 'Reload from disk', danger: true,
      });
      if (!ok || (typeof destroyed === 'boolean' && destroyed) || repoId !== targetRepo || path !== targetPath) return;
    }
    staleOnDisk = false;
    reloadKey++;
  }

  async function markResolved(): Promise<void> {
    if (!file || !canMark || saving || (typeof destroyed === 'boolean' && destroyed)) return;
    if (mark === 'keep') return takeSide('keep');
    const targetRepo = repoId, targetPath = path;
    saving = true;
    try {
      const content = composeContent();
      const fp = (file as LoadedConflictFile).worktree_fingerprint;
      if (fp) await api.post(`/repos/${encodeURIComponent(targetRepo)}/conflict/resolve`, { path: targetPath, content, expected_fingerprint: fp });
      else await git.resolveConflict(targetRepo, targetPath, content);
      if ((typeof destroyed === 'boolean' && destroyed) || repoId !== targetRepo || path !== targetPath) return;
      staleOnDisk = false;
      toasts.success('File resolved', targetPath);
      onresolved(targetPath);
    } catch (e) {
      if ((typeof destroyed === 'boolean' && destroyed) || repoId !== targetRepo || path !== targetPath) return;
      if ((e as { status?: number } | null)?.status === 409) {
        staleOnDisk = true;
        const reload = await confirmer.ask(
          `${targetPath} changed on disk (for example in the IDE) since this conflict view opened. Reload it to keep those edits instead of overwriting them?`,
          { title: 'File changed on disk', confirmLabel: 'Reload file', cancelLabel: 'Keep open', danger: false },
        );
        if (reload && !(typeof destroyed === 'boolean' && destroyed) && repoId === targetRepo && path === targetPath) void reloadFromDisk(true);
      } else {
        toastError('Couldn’t resolve the file', e);
      }
    } finally { saving = false; }
  }
</script>

<svelte:window onkeydown={onPaneKeydown} />

<div class="pane" bind:this={paneEl} tabindex="-1">
  <div class="pane-head">
    <span class="mono pane-path" title={path}>{path}</span>
    <button
      type="button"
      class="icon-btn"
      onclick={() => void copyWithToast(path, 'file path')}
      title="Copy file path"
      aria-label="Copy file path"
    >
      <Icon name="copy" size={13} />
    </button>
    <button
      type="button"
      class="icon-btn"
      onclick={openInIde}
      title="Open in IDE"
      aria-label="Open file in IDE"
    >
      <Icon name="code" size={13} />
    </button>
    <button
      type="button"
      class="icon-btn"
      onclick={() => void reloadFromDisk()}
      disabled={loading || saving}
      title="Reload conflict from disk"
      aria-label="Reload conflict from disk"
    >
      <Icon name="refresh" size={13} />
    </button>
    <span class="grow"></span>
    {#if staleOnDisk}
      <span class="stale-warn" use:announceShown={{ text: 'File changed on disk — reload before resolving', assertive: true }}>Changed on disk — reload before resolving</span>
    {/if}
    {#if conflictCount > 0}
      <span class="progress" class:done={allDecided}>
        {decidedCount}/{conflictCount} resolved
      </span>
    {/if}
    <button
      class="btn small primary pane-resolve"
      disabled={!canMark || saving}
      onclick={markResolved}
      title={canMark
        ? 'Mark this file resolved'
        : file && (file.is_binary || !file.worktree_present)
          ? 'Choose a whole side or delete the file above'
          : 'Resolve every conflict first'}
    >
      {saving ? 'Saving…' : 'Mark file resolved'}
    </button>
  </div>

  <div class="pane-body">
    {#if !file}
      <LoadState what="this conflict" {loading} error={loadError} empty rows={8} onretry={() => reloadKey++} />
    {:else}
      <div class="whole-actions">
        <button class="btn small" disabled={saving} title="Take {oursLabel}" onclick={() => takeSide('ours')}><span class="take-label">{file.ours_present ? `Take ${oursLabel}` : `Take ${oursLabel} (delete)`}</span></button>
        <button class="btn small" disabled={saving} title="Take {theirsLabel}" onclick={() => takeSide('theirs')}><span class="take-label">{file.theirs_present ? `Take ${theirsLabel}` : `Take ${theirsLabel} (delete)`}</span></button>
        {#if conflictCount === 0}
          <button class="btn small" disabled={saving || !file.worktree_present} onclick={() => takeSide('keep')}>Keep working file</button>
          <button class="btn small danger" disabled={saving} onclick={() => takeSide('delete')}>Delete file…</button>
        {/if}
      </div>
      {#if file.is_binary}
        <div class="binary dim">
          Binary file — choose a whole side above, or keep your edited working file.
        </div>
      {:else}
        {#each file.segments as seg, si (`${fileRenderEpoch}:${si}`)}
          {#if seg.kind === 'context'}
            {#if seg.lines.length > 0}
              <pre class="context mono">{seg.lines.join('\n')}</pre>
            {/if}
          {:else}
            {@const ord = conflictOrdinal(file.segments, si)}
            <div class="hunk-anchor" bind:this={hunkEls[ord]}>
              <ConflictHunk
                ours={seg.ours}
                theirs={seg.theirs}
                base={seg.base}
                index={ord + 1}
                {path}
                {oursLabel}
                {theirsLabel}
                {oursName}
                {theirsName}
                fileCrlf={crlfFile}
                initialChoice={choices[ord] ?? null}
                onresolve={(lines) => setChoice(ord, lines)}
              />
            </div>
          {/if}
        {/each}
        {#if conflictCount === 0}
          {#if !file.ours_present || !file.theirs_present}
            <EmptyState variant="panel" icon="file"
              title="Deleted on {file.ours_present ? theirsLabel : oursLabel}"
              body="Take the version from {file.ours_present ? oursLabel : theirsLabel} or delete the file above." />
          {:else if file.worktree_present}
            <EmptyState variant="panel" icon="file" title="No conflict markers" body="Mark this file resolved to continue, or restore git’s conflict markers to pick again." />
            <!-- G-254: the sides as git's index holds them, though the markers are gone. -->
            <div class="stages">
              {#if file.stages}
                {#each [['Base', file.stages.base], [oursLabel, file.stages.ours], [theirsLabel, file.stages.theirs]] as [label, text] (label)}
                  <details><summary>{label}</summary><pre class="context mono">{text ?? '(absent, binary or over 1 MiB)'}</pre></details>
                {/each}
              {/if}
              <button class="btn small" disabled={saving} onclick={restoreMarkers}>Restore conflict markers…</button>
            </div>
          {:else}
            <EmptyState variant="panel" icon="file" title="Deleted in the working tree" body="Take a side or delete the file above." />
          {/if}
        {/if}
      {/if}
    {/if}
  </div>

  <!-- ── Output: live preview of the resolved file ── -->
  {#if file && !file.is_binary && conflictCount > 0}
    <div class="output" class:open={outputOpen}>
      <div class="output-bar">
        <button
          class="output-toggle"
          onclick={() => (outputOpen = !outputOpen)}
          aria-expanded={outputOpen}
        >
          <Icon name={outputOpen ? 'chevronDown' : 'chevronRight'} size={12} />
          <span class="output-title">Output</span>
        </button>
        <span class="grow"></span>
        <span class="output-nav">
          <span class="output-count">conflict {Math.min(current + 1, conflictCount)} of {conflictCount}</span>
          <button
            type="button"
            class="nav-btn"
            onclick={() => goToUnresolved(-1)}
            title="Previous unresolved conflict (⌥↑)"
            aria-label="Previous unresolved conflict"
          >
            <Icon name="chevronUp" size={12} />
          </button>
          <button
            type="button"
            class="nav-btn"
            onclick={() => goToUnresolved(1)}
            title="Next unresolved conflict (⌥↓)"
            aria-label="Next unresolved conflict"
          >
            <Icon name="chevronDown" size={12} />
          </button>
        </span>
      </div>
      {#if outputOpen}
        <div class="output-body">
          {#each outputSegs as seg, i (i)}
            {#if seg.kind === 'context'}
              <pre class="out-context mono">{seg.text}</pre>
            {:else if seg.kind === 'resolved'}
              {#if seg.deleted}
                <div class="out-deleted dim mono">‹conflict {seg.ord + 1}: block removed›</div>
              {:else}
                <pre class="out-resolved mono">{seg.text}</pre>
              {/if}
            {:else}
              <button class="out-unresolved" onclick={() => goTo(seg.ord)} title="Jump to conflict {seg.ord + 1}">
                <Icon name="merge" size={12} />
                conflict {seg.ord + 1} — unresolved
              </button>
            {/if}
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .whole-actions { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 12px; }
  /* "Take <long branch>" ellipsizes within the pane instead of overflowing it. */
  .whole-actions :global(.btn) { max-width: 100%; min-width: 0; overflow: hidden; white-space: nowrap; }
  .take-label { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .pane {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    container-type: inline-size;
  }
  .pane-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    background: var(--surface-2);
    flex-shrink: 0;
  }
  .pane-path {
    font-size: var(--fs-s);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .grow {
    flex: 1;
  }
  .progress {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 2px 6px;
    border-radius: 999px;
    background: var(--surface);
    border: 1px solid var(--border);
    white-space: nowrap;
  }
  .progress.done {
    color: var(--accent-text);
    border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
  }
  .pane-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  /* The body scrolls; its blocks never shrink (a short phone pane squeezed
     the overflow-x context lines to nothing). */
  .pane-body > * {
    flex-shrink: 0;
  }
  .hunk-anchor {
    scroll-margin: 12px;
  }
  .context {
    margin: 0;
    padding: 4px 10px;
    font-size: var(--fs-xs);
    line-height: 1.55;
    color: var(--text-dim);
    background: color-mix(in srgb, var(--text-dim) 4%, transparent);
    border-radius: var(--radius-s);
    white-space: pre-wrap;
    word-break: break-all;
    overflow-x: auto;
  }
  .binary {
    padding: 16px;
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* ── Output preview pane ── */
  .output {
    flex-shrink: 0;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .output.open {
    flex-basis: 34%;
    max-height: 42%;
  }
  .output-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 10px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .output-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    cursor: pointer;
    padding: 2px 0;
  }
  .output-nav {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .output-count {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .nav-btn {
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
    cursor: pointer;
  }
  .nav-btn:hover {
    color: var(--text);
    background: var(--hover);
  }
  .output-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 6px 10px;
  }
  .out-context {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
    white-space: pre-wrap;
    word-break: break-all;
  }
  .out-resolved {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text);
    background: color-mix(in srgb, var(--success) 10%, transparent);
    border-inline-start: 2px solid color-mix(in srgb, var(--success) 60%, transparent);
    padding: 1px 8px;
    white-space: pre-wrap;
    word-break: break-all;
  }
  .out-deleted {
    font-size: var(--fs-xs);
    font-style: italic;
    padding: 1px 8px;
    border-inline-start: 2px solid var(--border);
  }
  .out-unresolved {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    border: 1px dashed color-mix(in srgb, var(--warning) 55%, transparent);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 2px 8px;
    margin: 2px 0;
    cursor: pointer;
    text-align: start;
  }

  /* ── A narrow pane (a phone, a tablet beside the list): the path takes its
     own line and long lines wrap. ── */
  @container (max-width: 600px) {
    .pane-head {
      flex-wrap: wrap;
      gap: 6px 10px;
    }
    .pane-path {
      flex-basis: 100%;
      font-size: var(--fs-m);
    }
    .pane-body {
      padding: 10px;
    }
    .context {
      word-break: break-word;
      overflow-wrap: anywhere;
    }
    .output.open {
      flex-basis: 40%;
      max-height: 45%;
    }
  }
  /* ── Touch: real targets. ── */
  @media (pointer: coarse) {
    .pane-resolve { min-block-size: var(--hit-min); }
    .context {
      font-size: var(--fs-s);
    }
    .nav-btn {
      width: 32px;
      height: 32px;
    }
    .output-toggle {
      min-height: 32px;
    }
  }
  .stale-warn { color: var(--warning); font-size: var(--fs-xs); font-weight: 500; white-space: nowrap; }
  .stages {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    padding: 0 12px 12px;
  }
  .stages details {
    align-self: stretch;
  }
  .stages summary {
    cursor: pointer;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
