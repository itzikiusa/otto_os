<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  // Promote a scratch file into a target project (Copy or Move) with import
  // rewrite preview, live collision rechecks, and destination-first commit (OT-16.25).
  import { api, ApiError } from '../../../lib/api/client';
  import Badge from '../../../lib/components/Badge.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { ide, ideBasename, sha256HexOfText, type IdeFileReadResp } from '../ideStore.svelte';
  import { ideEditingInsights } from '../editor/ideEditingInsightsState.svelte';
  import { canonicalRootKey } from './ideProjectHelpers';
  import { isScratchesRoot, onScratches } from './ideScratches.svelte';
  import {
    executeScratchPromotionWorkflow,
    buildScratchPromotionPlan,
    resolveDestinationProjectFiles,
    validScratchDestination,
    type ScratchPromotionMode,
    type ScratchPromotionPlan,
  } from './ideScratchesPromotion';

  const scratchPath = $derived(ideEditingInsights.scratchPromotePath ?? '');
  const candidateProjects = $derived(
    ide.namedProjects.filter((p) => p.primary_root && !isScratchesRoot(p.primary_root)),
  );

  let mode = $state<ScratchPromotionMode>('copy');
  let targetProjectRoot = $state('');
  let targetRelPath = $state('');
  let allowOverwrite = $state(false);
  let source = $state.raw<{ content: string; sha: string } | null>(null);
  let destination = $state.raw<{ content: string | null; sha256: string | null } | null>(null);
  let resolvedProjectFiles = $state.raw<string[]>([]);
  let resolvingProjectFiles = $state(false);
  let committing = $state(false);
  let errorMsg = $state<string | null>(null);
  let sourceError = $state<string | null>(null);
  let destinationError = $state<string | null>(null);
  let retry = $state(0);

  function currentScratch() {
    return onScratches() && canonicalRootKey(scratchPath).startsWith(canonicalRootKey(ide.target.root) + '/') &&
      !scratchPath.split('/').includes('..');
  }

  async function readLocal(root: string, path: string) {
    const params = new URLSearchParams({ kind: 'local', root, path });
    const file = await api.get<IdeFileReadResp>(`/ide/fs/file?${params}`);
    if (!file.path || canonicalRootKey(file.path) !== canonicalRootKey(path) || file.truncated || file.binary ||
        file.read_only || !file.sha256 || typeof file.content !== 'string') {
      throw new Error('Choose a writable text file inside the project.');
    }
    return file;
  }

  async function readDestination(root: string, path: string) {
    try {
      const file = await readLocal(root, path);
      return { exists: true, content: file.content, sha256: file.sha256 };
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) return { exists: false, content: null, sha256: null };
      throw e;
    }
  }

  $effect(() => {
    if (!scratchPath) return;
    targetRelPath = ideBasename(scratchPath);
    targetProjectRoot = candidateProjects[0]?.primary_root ?? '';
  });

  $effect(() => {
    void retry;
    source = null;
    sourceError = null;
    if (!currentScratch()) {
      sourceError = 'Select a file inside the active Scratches project.';
      return;
    }
    const open = ide.tabs.find(t => t.path === scratchPath);
    if (open) {
      if (open.error || open.loading || open.crashRecovery || open.truncated || open.binary || open.readOnly || !open.sha256) {
        sourceError = 'Open the full scratch file and resolve any pending recovery first.';
      } else source = { content: ide.getBuffer(scratchPath), sha: open.sha256 };
      return;
    }
    let canceled = false;
    void readLocal(ide.target.root, scratchPath).then(file => {
      if (!canceled) source = { content: file.content, sha: file.sha256 };
    }).catch(() => { if (!canceled) sourceError = 'Couldn’t read the complete scratch file.'; });
    return () => { canceled = true; };
  });

  $effect(() => {
    void retry;
    const root = targetProjectRoot.trim().replace(/\/+$/, '');
    const rel = targetRelPath.trim();
    destination = null;
    destinationError = null;
    errorMsg = null;
    allowOverwrite = false;
    if (!root || !rel) return;
    if (!validScratchDestination(root, rel) || isScratchesRoot(root) ||
        canonicalRootKey(root + '/' + rel) === canonicalRootKey(scratchPath)) {
      destinationError = 'Choose a project folder and a relative file path inside it.';
      return;
    }
    let canceled = false;
    void readDestination(root, root + '/' + rel).then(result => {
      if (!canceled) destination = result;
    }).catch(() => { if (!canceled) destinationError = 'Couldn’t verify a writable destination inside this project.'; });
    return () => { canceled = true; };
  });

  // OT-16.25: resolve referenced `@project/...` paths in the selected destination project
  // independently of open tabs so closed destination files are rewritten before copy/move.
  $effect(() => {
    void retry;
    const src = source;
    const root = targetProjectRoot.trim().replace(/\/+$/, '');
    const openTabPaths = ide.tabs.map((t) => t.path);
    resolvedProjectFiles = [];
    if (!src || !root || !validScratchDestination(root, 'a') || isScratchesRoot(root)) {
      resolvingProjectFiles = false;
      return;
    }
    let canceled = false;
    resolvingProjectFiles = true;
    void resolveDestinationProjectFiles({
      scratchContent: src.content,
      targetProjectRoot: root,
      openTabPaths,
      fileExists: async (absPath) => {
        try {
          const params = new URLSearchParams({ kind: 'local', root, path: absPath });
          const file = await api.get<IdeFileReadResp>(`/ide/fs/file?${params}`);
          return Boolean(file && typeof file.content === 'string' && !file.binary);
        } catch {
          return false;
        }
      },
    })
      .then((files) => {
        if (!canceled) resolvedProjectFiles = files;
      })
      .finally(() => {
        if (!canceled) resolvingProjectFiles = false;
      });
    return () => {
      canceled = true;
    };
  });

  const plan = $derived.by((): ScratchPromotionPlan | null => {
    const root = targetProjectRoot.trim();
    const rel = targetRelPath.trim();
    if (!source || !destination || resolvingProjectFiles || !scratchPath || !root || !rel) return null;
    const destFull = `${root.replace(/\/+$/, '')}/${rel.replace(/^\/+/, '')}`;
    const destTab = ide.tabs.find((t) => t.path === destFull);
    return buildScratchPromotionPlan({
      scratchPath,
      scratchContent: source.content,
      targetProjectRoot: root,
      targetRelPath: rel,
      mode,
      projectFiles: resolvedProjectFiles,
      existingDestinationContent: destination.content,
      destinationExternalDiskContent: destination.content,
      destinationOpenTab: destTab
        ? { content: destTab.content, baseContent: destTab.savedContent, dirty: Boolean(destTab.dirty) }
        : null,
    });
  });

  async function onCommit(): Promise<void> {
    if (!plan || !source || !destination || committing || !currentScratch()) return;
    const snapshot = plan, original = source;
    const stillCurrent = () => currentScratch() && plan === snapshot && source === original;
    committing = true;
    errorMsg = null;
    const root = targetProjectRoot.trim().replace(/\/+$/, '');
    try {
      const result = await executeScratchPromotionWorkflow({
        plan,
        originalScratchContent: original.content,
        observedDestinationSha256: destination.sha256,
        observedDestinationContent: destination.content,
        allowOverwriteExisting: allowOverwrite,
        io: {
          readDestination: path => readDestination(root, path),
          writeDestination: async (destPath, content, expectedSha) => {
            const sha = expectedSha ?? await sha256HexOfText('');
            if (!sha || !stillCurrent()) throw new Error('The preview changed. Review it before continuing.');
            await api.put('/ide/fs/file', {
              target: { kind: 'local', root },
              path: destPath,
              content,
              expected_sha256: sha,
              create_dirs: true,
            });
          },
          deleteScratch: async (srcPath) => {
            if (!stillCurrent() || !await ide.mutateFs('delete', srcPath, undefined, original.sha)) {
              throw new Error('The destination was written. The original scratch could not be removed safely.');
            }
          },
        },
      });
      if (!result.applied) {
        errorMsg = result.error ?? 'Promotion could not be completed.';
        return;
      }
      toasts.success(
        snapshot.mode === 'move' ? 'Moved scratch into project' : 'Copied scratch into project',
        snapshot.targetRelPath,
      );
      ideEditingInsights.closeScratchPromote();
    } catch (e) {
      toastError('Couldn’t promote scratch', e);
    } finally {
      committing = false;
    }
  }
</script>

{#if scratchPath}
  <Modal
    title="Promote Scratch to Project"
    width={580}
    onclose={() => { if (!committing) ideEditingInsights.closeScratchPromote(); }}
  >
    <div class="sp-root" data-testid="ide-scratch-promote-modal">
      <div class="sp-row">
        <span class="sp-label">Source scratch</span>
        <code class="sp-mono" dir="ltr">{ideBasename(scratchPath)}</code>
      </div>

      <div class="sp-row">
        <span class="sp-label">Action</span>
        <div class="segmented" role="group" aria-label="Promotion mode">
          <button type="button" disabled={committing} aria-pressed={mode === 'copy'} onclick={() => { mode = 'copy'; }}>Copy (keep scratch)</button>
          <button type="button" disabled={committing} aria-pressed={mode === 'move'} onclick={() => { mode = 'move'; }}>Move (remove after commit)</button>
        </div>
      </div>

      <label class="sp-field">
        <span class="sp-label">Target project root</span>
        {#if candidateProjects.length > 0}
          <select disabled={committing} class="sp-input" bind:value={targetProjectRoot}>
            {#each candidateProjects as p (p.id)}
              <option value={p.primary_root}>{p.name} ({p.primary_root})</option>
            {/each}
          </select>
        {:else}
          <input disabled={committing} class="sp-input" type="text" dir="ltr" placeholder="/path/to/project" bind:value={targetProjectRoot} />
        {/if}
      </label>

      <label class="sp-field">
        <span class="sp-label">Target relative path</span>
        <input disabled={committing} class="sp-input sp-mono" type="text" dir="ltr" placeholder="src/utils/helper.ts" bind:value={targetRelPath} />
      </label>

      {#if plan}
        <div class="sp-box">
          <div class="sp-head">
            <span class="sp-label">Preview</span>
            <Badge
              tone={plan.collision === 'none' ? 'ok' : 'warn'}
              label={plan.collision === 'none' ? 'Ready' : plan.collision.replace(/_/g, ' ')}
            />
          </div>
          {#if plan.collisionDetail}
            <p class="sp-warn">{plan.collisionDetail}</p>
            {#if plan.collision === 'destination_exists'}
              <label class="sp-check">
                <input disabled={committing} type="checkbox" bind:checked={allowOverwrite} />
                <span>Overwrite existing destination file</span>
              </label>
            {/if}
          {/if}
          {#if plan.importRewrites.length > 0}
            <p class="sp-note">{plural(plan.importRewrites.length, 'import rewrite')} previewed:</p>
            <div class="sp-rewrites" dir="ltr">
              {#each plan.importRewrites as rw (rw.lineNumber)}
                <div class="sp-rw-before">- L{rw.lineNumber}: {rw.beforeLine}</div>
                <div class="sp-rw-after">+ L{rw.lineNumber}: {rw.afterLine}</div>
              {/each}
            </div>
          {:else}
            <p class="sp-note">No import rewrites needed for this target path.</p>
          {/if}
        </div>
      {/if}

      <div role="alert">
        {#if sourceError || destinationError}
          <LoadState empty what="promotion preview" error={sourceError ?? destinationError}
            onretry={committing ? undefined : () => retry++} />
        {/if}
        {#if errorMsg}<p class="sp-err">{errorMsg}</p>{/if}
      </div>
    </div>

    {#snippet footer()}
      <button type="button" class="btn ghost" disabled={committing} onclick={() => ideEditingInsights.closeScratchPromote()}>
        Cancel
      </button>
      <button
        type="button"
        class="btn primary"
        disabled={!plan || committing || !(plan.collision === 'none' || (plan.collision === 'destination_exists' && allowOverwrite))}
        onclick={() => void onCommit()}
        data-testid="ide-scratch-promote-confirm"
      >
        {committing ? 'Promoting…' : mode === 'move' ? 'Move to project' : 'Copy to project'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .sp-root { display: flex; flex-direction: column; gap: var(--sp-3); }
  .sp-row { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); }
  .sp-field { display: flex; flex-direction: column; gap: var(--sp-1); }
  .sp-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .sp-mono { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); }
  .sp-input { padding: var(--sp-2); background: var(--surface-2); color: var(--text); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-xs); }
  .sp-box { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-3); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .sp-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); }
  .sp-note { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .sp-warn { margin: 0; font-size: var(--fs-xs); color: var(--warning); }
  .sp-err { margin: 0; font-size: var(--fs-xs); color: var(--danger); }
  .sp-check { display: inline-flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--text); }
  .sp-rewrites { font-family: var(--font-mono); font-size: var(--fs-xs); max-block-size: 120px; overflow-y: auto; }
  .sp-rw-before { color: var(--danger); }
  .sp-rw-after { color: var(--success); }
</style>
