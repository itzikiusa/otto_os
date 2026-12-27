<script lang="ts">
  // Run a command on another Mac: which folder, which command, where, and what
  // is sent. Nothing leaves this Mac before Run, and Run waits for the list.
  import Modal from '../components/Modal.svelte';
  import Icon from '../components/Icon.svelte';
  import LoadState from '../components/LoadState.svelte';
  import EmptyState from '../components/EmptyState.svelte';
  import PathField from '../components/PathField.svelte';
  import { remoteWorkApi } from '../api/remoteWork';
  import type { RemoteComputer, RemoteRun, RemoteSendPreview } from '../api/types';
  import { announce } from '../announce.svelte';
  import { loadErrorText } from '../loadError';
  import { formatBytes } from '../metric-format';
  import { router } from '../router.svelte';
  import { lsGet, lsSet } from '../storage';
  import { phoneDevice } from '../stores/phoneDevice.svelte';
  import { computerWord, countFiles, loadLine, parseLastCommands, rememberCommand, resultNames, runComputers } from './model';

  export interface RunSeed { folder?: string; command?: string; results?: string; computer?: string }
  interface Props {
    seed?: RunSeed;
    onclose: () => void;
    onstarted: (run: RemoteRun) => void;
  }
  let { seed = {}, onclose, onstarted }: Props = $props();

  const KEY = 'otto.remoteWork.last';
  const last = parseLastCommands(lsGet(KEY));
  // svelte-ignore state_referenced_locally
  const first = last.find((l) => l.folder === seed.folder) ?? (seed.folder ? null : last[0]);
  // svelte-ignore state_referenced_locally
  let folder = $state(seed.folder ?? first?.folder ?? '');
  // svelte-ignore state_referenced_locally
  let command = $state(seed.command || first?.command || '');
  // svelte-ignore state_referenced_locally
  let results = $state(seed.results ?? first?.results ?? '');
  // svelte-ignore state_referenced_locally
  let computer = $state(seed.computer ?? '');
  const onPhone = $derived(phoneDevice.isPairedPhone);

  let computers = $state.raw<RemoteComputer[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  let preview = $state.raw<RemoteSendPreview | null>(null);
  let previewing = $state(false);
  let previewError = $state('');
  let previewed = $state('');
  let starting = $state(false);
  let error = $state('');

  /** A Mac that may only be controlled from here is not offered. */
  const offered = $derived(runComputers(computers));
  const online = $derived(offered.filter((c) => c.state === 'online'));
  const chosen = $derived(offered.find((c) => c.id === computer) ?? null);
  const target = $derived(chosen ?? online.find((c) => c.least_busy) ?? online[0] ?? null);
  const ready = $derived(!!command.trim() && !!preview && previewed === folder.trim() && !!target && target.state === 'online');

  async function load(): Promise<void> {
    loading = true;
    loadError = '';
    try {
      computers = await remoteWorkApi.computers();
      if (computer && !offered.some((c) => c.id === computer)) computer = '';
    } catch (e) {
      loadError = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  $effect(() => { if (!onPhone) void load(); });

  let again = $state(0);
  $effect(() => {
    const at = folder.trim();
    void again;
    preview = null;
    previewError = '';
    if (!at || onPhone) { previewing = false; return; }
    previewing = true;
    const ctrl = new AbortController();
    const timer = setTimeout(() => {
      remoteWorkApi.preview(at, ctrl.signal).then(
        (p) => { if (!ctrl.signal.aborted) { preview = p; previewed = at; previewing = false; } },
        (e) => { if (!ctrl.signal.aborted) { previewError = loadErrorText(e); previewing = false; } });
    }, 350);
    return () => { clearTimeout(timer); ctrl.abort(); };
  });

  async function start(): Promise<void> {
    if (starting || !ready) return;
    starting = true;
    error = '';
    try {
      const run = await remoteWorkApi.start({
        folder: folder.trim(), command: command.trim(), computer: computer || undefined, results: resultNames(results),
        repository: preview?.root,
      });
      lsSet(KEY, JSON.stringify(rememberCommand(parseLastCommands(lsGet(KEY)), { folder: folder.trim(), command: command.trim(), results })));
      onstarted(run);
    } catch (e) {
      error = loadErrorText(e);
      announce(error, { assertive: true });
    } finally {
      starting = false;
    }
  }

  function openSettings(): void {
    onclose();
    router.go('settings/remote-computers');
  }
</script>

<Modal title="Run on another Mac" width={600} {onclose} dismissable={!starting}>
  {#if onPhone}
    <EmptyState icon="phone" variant="panel" title="Start it on your Mac" body="A paired phone can follow and cancel runs. New ones are started on the Mac." />
  {:else}
    <LoadState what="the computers" variant="panel" {loading} error={loadError} empty={!computers.length} onretry={() => void load()} rows={4}>
      {#snippet emptyView()}
        <EmptyState icon="play" variant="panel" title="Add a computer first" body="Another Mac with Otto can run builds and tests for this one, once you pair the two.">
          <button class="btn primary" onclick={openSettings}>Open Remote computers</button>
        </EmptyState>
      {/snippet}
      {#if !offered.length}
        <EmptyState icon="play" variant="panel" title={computers.length === 1 ? `${computers[0].name} runs no commands for this Mac` : 'None of your other Macs runs commands for this one'}
          body="To change that, open Settings → Remote computers in Otto on the other Mac and turn on “Let this Mac run work”. If this Mac has an “Allow…” button there, choose it too." />
      {:else}
      <form id="run-on-mac" onsubmit={(e) => { e.preventDefault(); void start(); }}>
        <div class="field">
          <label for="rf-folder">Project folder</label>
          <PathField bind:value={folder}><input id="rf-folder" class="input mono" dir="ltr" autocomplete="off" autocapitalize="off" spellcheck="false" bind:value={folder} /></PathField>
        </div>
        <div class="field">
          <label for="rf-command">Command</label>
          <textarea id="rf-command" class="input mono grow" style:--min-rows={2} dir="ltr" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="cargo test --workspace" bind:value={command}
            onkeydown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void start(); } }}></textarea>
          <span class="hint">Runs in that folder’s copy on the other Mac, with the tools installed there.</span>
        </div>
        <div class="field">
          <label for="rf-computer">Computer</label>
          <select id="rf-computer" class="input" bind:value={computer}>
            <option value="">Least busy{online.length ? ` (now ${(online.find((c) => c.least_busy) ?? online[0]).name})` : ''}</option>
            {#each offered as c (c.id)}
              <option value={c.id} disabled={c.state !== 'online'}>{c.name}{c.state === 'online' ? '' : ` · ${computerWord(c).label.toLowerCase()}`}</option>
            {/each}
          </select>
          {#if target?.status}<span class="hint">{loadLine(target.status)}</span>
          {:else}<span class="hint bad">No computer answers now. Check that the other Mac is awake and on the same network.</span>{/if}
        </div>
        <div class="field">
          <label for="rf-results">Files to bring back (optional)</label>
          <input id="rf-results" class="input mono" dir="ltr" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="dist/app.zip, coverage/*.xml" bind:value={results} />
          <span class="hint">Names from the project’s top folder, with commas. Otto keeps them with the run and never writes them into your project.</span>
        </div>
      </form>

      <section class="send" aria-labelledby="rf-send" data-testid="remote-preview">
        <h3 id="rf-send">What is sent</h3>
        {#if previewing}
          <p class="dim">Reading the project…</p>
        {:else if previewError}
          <LoadState what="the list of files" variant="compact" error={previewError} empty onretry={() => (again += 1)} />
        {:else if preview}
          <p class="dim">
            <strong>{countFiles(preview.file_count)}, {formatBytes(preview.total_bytes)}</strong> of {preview.repo_name}, with your uncommitted changes.
            Files that didn’t change since the last run there are not sent again.
          </p>
          <details>
            <summary>Files</summary>
            <ul class="files" dir="ltr">
              {#each preview.files as f (f)}<li>{f}</li>{/each}
              {#if preview.file_count > preview.files.length}<li class="dim">and {countFiles(preview.file_count - preview.files.length)} more</li>{/if}
            </ul>
          </details>
          {#if preview.skipped_count}
            <details>
              <summary>{countFiles(preview.skipped_count)} not sent: {preview.skipped_count === 1 ? 'it' : 'they'} may hold secrets or can’t be sent</summary>
              <ul class="files" dir="ltr">
                {#each preview.skipped as s (s.path)}<li>{s.path} <span class="dim" dir="auto">{s.reason}</span></li>{/each}
                {#if preview.skipped_count > preview.skipped.length}<li class="dim">and {countFiles(preview.skipped_count - preview.skipped.length)} more</li>{/if}
              </ul>
            </details>
          {/if}
          <p class="dim">Files that git ignores and .env files always stay here.</p>
        {:else}
          <p class="dim">Choose a folder to see the list.</p>
        {/if}
      </section>
      {#if error}<p class="problem" data-testid="run-error"><Icon name="warning" size={13} /> <span>{error}</span></p>{/if}
      {/if}
    </LoadState>
  {/if}
  {#snippet footer()}
    <button class="btn" disabled={starting} onclick={onclose}>Cancel</button>
    {#if !onPhone && offered.length}
      <button class="btn primary" type="submit" form="run-on-mac" disabled={!ready || starting}>
        <Icon name="play" size={12} /> {starting ? 'Starting…' : target?.state === 'online' ? `Run on ${target.name}` : 'Run'}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  textarea { inline-size: 100%; }
  .mono { font-family: var(--font-mono); font-size: var(--fs-s); }
  .field .hint.bad { color: var(--danger); }
  .send { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; padding: 10px 12px; border-radius: var(--radius-m); background: var(--surface-2); }
  h3 { margin: 0; font-size: var(--fs-s); font-weight: 600; }
  .dim { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .dim strong { font-weight: 600; color: var(--text); }
  details { inline-size: 100%; font-size: var(--fs-s); }
  summary { cursor: pointer; }
  .files { margin: 6px 0 0; padding: 0; list-style: none; max-block-size: 180px; overflow: auto; font-family: var(--font-mono); font-size: var(--fs-xs); line-height: 1.6; }
  .files li { white-space: nowrap; }
  .problem { display: flex; align-items: baseline; gap: 6px; margin: 12px 0 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
</style>
