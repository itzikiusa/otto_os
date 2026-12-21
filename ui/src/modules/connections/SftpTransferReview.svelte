<script lang="ts">
  import { onMount } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { announceShown } from '../../lib/announce.svelte';
  import { api } from '../../lib/api/client';
  import type { Connection, SftpPreview, SftpPreviewReq, SftpReviewFile } from '../../lib/api/types';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { humanSize } from './sftpBrowserHelpers';
  import { compareFile, mode, transferTarget } from './sftpReview';

  interface Props {
    conn: Connection;
    local: string;
    folder: boolean;
    remote: string;
    limit?: number;
    current: () => boolean;
    onclose: () => void;
    onupload: (rows: SftpReviewFile[], preserve: boolean) => void;
  }
  let { conn, local, folder, remote, limit, current, onclose, onupload }: Props = $props();
  const selected = new SvelteSet<string>();
  const excluded = new Set<string>();
  function chooseFile(path: string, enabled: boolean) {
    if (enabled) { selected.add(path); excluded.delete(path); }
    else { selected.delete(path); excluded.add(path); }
  }
  let preview = $state.raw<SftpPreview | null>(null);
  let error = $state('');
  let checksum = $state(false);
  let preserve = $state(false);
  let skip = $state(true);
  let controller: AbortController | undefined;
  const rows = $derived(preview?.files.map(file => ({ file, ...compareFile(file, !!preview?.atomic) })) ?? []);
  const chosen = $derived(rows.filter(r => r.allowed && !(skip && r.unchanged) && selected.has(r.file.remote_path)).map(r => r.file));
  const total = $derived(chosen.reduce((sum, r) => sum + r.local.size, 0));
  const tooLarge = $derived(preview?.available != null && total > preview.available);
  const replacements = $derived(chosen.filter(r => r.remote).length);
  const date = (stamp: number) => new Date(stamp * 1000).toLocaleString();

  async function compare() {
    controller?.abort();
    const ac = controller = new AbortController();
    preview = null;
    error = '';
    selected.clear();
    try {
      if (!current()) throw new Error('SSH profile changed. Reopen Files.');
      const body: SftpPreviewReq = {
        target: transferTarget(conn), local_path: local, remote_dir: remote, folder, checksum, kib_per_second: limit,
      };
      const result = await api.long.post<SftpPreview>(`/connections/${encodeURIComponent(conn.id)}/sftp/preview`, body, ac.signal);
      if (ac.signal.aborted) return;
      if (!current()) throw new Error('SSH profile changed. Reopen Files.');
      preview = result;
      for (const file of result.files) {
        if (!excluded.has(file.remote_path) && compareFile(file, result.atomic).allowed && (!folder || !file.local_path.split('/').pop()?.startsWith('.'))) selected.add(file.remote_path);
      }
    } catch (e) { if (!ac.signal.aborted) error = loadErrorText(e); }
  }
  onMount(() => { void compare(); return () => controller?.abort(); });
</script>

<Modal title={folder ? 'Compare folders' : 'Review upload'} width={760} {onclose}>
  <section class="review" aria-label="Review SFTP uploads">
    <div class="paths">
      <div>From <bdi dir="ltr">{local}</bdi></div>
      <div>To {conn.name} · {conn.environment} · <bdi dir="ltr">{String(conn.params.host)}{remote}</bdi></div>
    </div>
    {#if error}
      <LoadState what="transfer details" variant="compact" {error} empty onretry={() => void compare()} />
    {:else if !preview}
      <p use:announceShown={checksum ? 'Comparing SHA-256' : 'Checking destination and available space'}>{checksum ? 'Reading files to compare SHA-256…' : 'Checking destination and available space…'}</p>
    {:else}
      <div class="options">
        <label><input type="checkbox" checked={checksum} onchange={e => { checksum = e.currentTarget.checked; void compare(); }} /> Compare SHA-256</label>
        <label><input type="checkbox" bind:checked={skip} /> Skip unchanged</label>
        <label><input type="checkbox" bind:checked={preserve} /> Preserve modification time</label>
      </div>
      {#if folder}
        <p>Top-level files only. Hidden files start unchecked. {preview.excluded} other entries excluded.</p>
      {/if}
      <div class="files">
        {#each rows as row (row.file.remote_path)}
          {@const file = row.file}
          {@const other = file.remote}
          <label class="item">
            <input type="checkbox" disabled={!row.allowed || (skip && row.unchanged)}
              checked={row.allowed && !(skip && row.unchanged) && selected.has(file.remote_path)}
              onchange={e => chooseFile(file.remote_path, e.currentTarget.checked)} />
            <span>
              <strong dir="ltr">{file.remote_path.split('/').pop()}</strong> · {row.label}
              <span class="line">Local · {humanSize(file.local.size)} · {date(file.local.modified)} · mode {mode(file.local.mode & 0o777)}</span>
              {#if other}
                <span class="line">Remote · {humanSize(other.size)} · {date(other.modified)} · mode {mode(other.mode)} · UID {other.uid} · GID {other.gid}</span>
              {/if}
              {#if file.local_hash}<span class="line mono" dir="ltr">Local SHA-256 {file.local_hash}</span>{/if}
              {#if file.remote_hash}<span class="line mono" dir="ltr">Remote SHA-256 {file.remote_hash}</span>{/if}
            </span>
          </label>
        {:else}
          <p>No regular files to upload.</p>
        {/each}
      </div>
      {#if !checksum}<p>“Skip unchanged” compares size and date. Enable SHA-256 to compare contents.</p>{/if}
      <p>Uploads use local permissions without special bits. The SSH account ({String(conn.params.user || 'configured user')}) owns the file. The server assigns the group.</p>
      {#if replacements}<p class="warn">{replacements} {replacements === 1 ? 'file' : 'files'} will be replaced atomically after verification. Ownership may change.</p>{/if}
      <strong class:warn={tooLarge}>{chosen.length} selected · {humanSize(total)} required · {preview.available == null ? 'Free space unavailable' : humanSize(preview.available) + ' available'}</strong>
      {#if tooLarge}<p class="warn">Free space or select fewer files before uploading.</p>{/if}
    {/if}
  </section>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={!chosen.length || tooLarge || !current()} onclick={() => onupload(chosen, preserve)}>
      {replacements ? 'Upload and replace' : 'Upload'} ({chosen.length})
    </button>
  {/snippet}
</Modal>

<style>
  .review { display: grid; gap: var(--sp-3); min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .paths { display: grid; gap: var(--sp-1); padding-block-end: var(--sp-2); border-block-end: 1px solid var(--border); }
  .paths bdi { font-family: var(--font-mono); }
  .options { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); }
  label { display: flex; align-items: center; gap: var(--sp-2); }
  .files { max-block-size: 36vh; overflow: auto; border: 1px solid var(--border); border-radius: var(--radius-m); }
  .item { padding: var(--sp-3); }
  .item + .item { border-block-start: 1px solid var(--border); }
  .line { display: block; margin-block-start: var(--sp-1); color: var(--text-dim); }
  p { margin: 0; color: var(--text-dim); }
  .warn { color: var(--warning); }
  @media (max-width: 640px) {
    .options label { min-block-size: 36px; }
    .options { row-gap: 0; }
  }
</style>
