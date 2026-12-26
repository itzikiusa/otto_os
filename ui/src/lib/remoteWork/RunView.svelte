<script lang="ts">
  // One run on another Mac: state, live output, exit code, result files.
  import Modal from '../components/Modal.svelte';
  import Badge from '../components/Badge.svelte';
  import Icon from '../components/Icon.svelte';
  import LoadState from '../components/LoadState.svelte';
  import Notice from '../components/Notice.svelte';
  import RelTime from '../components/RelTime.svelte';
  import { ApiError, isAbortError } from '../api/client';
  import { remoteWorkApi } from '../api/remoteWork';
  import type { RemoteRun } from '../api/types';
  import { announce } from '../announce.svelte';
  import { copyWithToast } from '../clipboard';
  import { formatDuration } from '../components/run/runFormat';
  import { confirmer } from '../confirm.svelte';
  import { downloadBlob } from '../downloadBlob';
  import { loadErrorText } from '../loadError';
  import { formatBytes } from '../metric-format';
  import { useResourceSync } from '../resourceSync.svelte';
  import { now } from '../stores/now.svelte';
  import { phoneDevice } from '../stores/phoneDevice.svelte';
  import { toasts } from '../toast.svelte';
  import { addOutput, OUTPUT_KEPT, plainOutput, runEnded, runSeconds, runWord, SANDBOX_GUIDE, sandboxMayBeWhy, sentLine } from './model';

  interface Props {
    id: string;
    onclose: () => void;
    /** Open the form with this run's values. */
    onagain?: (run: RemoteRun) => void;
  }
  let { id, onclose, onagain }: Props = $props();

  let run = $state.raw<RemoteRun | null>(null);
  let raw = $state('');
  let loading = $state(true);
  let error = $state('');
  let from = $state(0);
  let busy = $state(false);
  let saving = $state(-2);
  let stuck = $state(true);
  let box = $state<HTMLElement | null>(null);

  const text = $derived(plainOutput(raw));
  const word = $derived(run ? runWord(run) : null);
  const ended = $derived(!!run && runEnded(run.state));
  const secs = $derived(run ? runSeconds(run, now()) : null);

  let retry = $state(0);
  $effect(() => {
    void retry;
    const ctrl = new AbortController();
    void follow(id, ctrl.signal);
    return () => ctrl.abort();
  });

  const wait = (ms: number, signal: AbortSignal) => new Promise<void>((done) => {
    const t = setTimeout(done, ms);
    signal.addEventListener('abort', () => { clearTimeout(t); done(); }, { once: true });
  });

  /** Follows the output until the run ended and all of it is here. */
  async function follow(of: string, signal: AbortSignal): Promise<void> {
    loading = true;
    error = '';
    raw = '';
    let failures = 0;
    let at = -1;
    while (!signal.aborted) {
      try {
        if (at < 0) {
          const first = await remoteWorkApi.run(of);
          if (signal.aborted) return;
          run = first;
          // Long output opens at its end; Save has all of it.
          at = from = Math.max(0, first.output_bytes - OUTPUT_KEPT);
          loading = false;
        }
        const was = run;
        const piece = await remoteWorkApi.output(of, at, was?.state, undefined, signal);
        if (signal.aborted) return;
        failures = 0;
        error = '';
        run = piece.run;
        if (piece.data) raw = addOutput(raw, piece.data);
        const before = at;
        at = piece.next;
        if (was && !runEnded(was.state) && runEnded(piece.run.state)) announce(`${runWord(piece.run).label}: ${piece.run.command}`);
        if (runEnded(piece.run.state) && (piece.next >= piece.total || piece.next === before)) return;
      } catch (e) {
        if (signal.aborted || (isAbortError(e) && signal.aborted)) return;
        failures++;
        const gone = e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 408 && e.status !== 429;
        // One dropped request is nothing to report; the next one goes on.
        if (gone || failures > 1) { error = loadErrorText(e); loading = false; }
        if (gone) return;
        await wait(Math.min(15_000, 1000 * 2 ** failures), signal);
      }
    }
  }

  // Facts that change without output (reconnecting, cancelling).
  useResourceSync({ kinds: ['remote_work'], refetch: async () => {
    if (!run || runEnded(run.state)) return true;
    try {
      const next = await remoteWorkApi.run(id);
      if (run && !runEnded(run.state) && next.id === run.id) run = next;
      return true;
    } catch { return false; }
  } });

  $effect(() => {
    void text;
    if (stuck && box) box.scrollTop = box.scrollHeight;
  });

  async function cancel(giveUp: boolean): Promise<void> {
    if (!run || busy) return;
    const ok = await confirmer.ask(
      giveUp
        ? `Otto stops waiting for ${run.computer_name}. The command may still run there, and its result will not come back.`
        : `This ends the command and everything it started on ${run.computer_name}.`,
      { title: giveUp ? 'Stop waiting?' : 'Cancel this run?', confirmLabel: giveUp ? 'Stop waiting' : 'Cancel run', danger: true });
    if (!ok || !run) return;
    busy = true;
    try {
      run = await remoteWorkApi.cancel(run.id, giveUp);
    } catch (e) {
      toasts.error('Couldn’t cancel the run', loadErrorText(e));
    } finally {
      busy = false;
    }
  }

  async function save(n: number, path: string): Promise<void> {
    if (saving !== -2) return;
    saving = n;
    try {
      const name = path.split('/').pop() || 'result';
      if (await downloadBlob(await remoteWorkApi.result(id, n), name)) toasts.success('File saved', name);
    } catch (e) {
      toasts.error('Couldn’t save the file', loadErrorText(e));
    } finally {
      saving = -2;
    }
  }

  async function saveOutput(): Promise<void> {
    if (!run || saving !== -2) return;
    saving = -1;
    try {
      const parts: string[] = [];
      for (let at = 0; ;) {
        const p = await remoteWorkApi.output(id, at, null, 0);
        parts.push(p.data);
        if (p.next <= at || p.next >= p.total) break;
        at = p.next;
      }
      await downloadBlob(new Blob(parts, { type: 'text/plain' }), `${run.repo_name}-output.txt`);
    } catch (e) {
      toasts.error('Couldn’t save the output', loadErrorText(e));
    } finally {
      saving = -2;
    }
  }

  async function forget(): Promise<void> {
    if (!run || busy) return;
    const ok = await confirmer.ask('Its output and the result files kept with it are deleted from this Mac.', { title: 'Delete this run?', confirmLabel: 'Delete', danger: true });
    if (!ok) return;
    busy = true;
    try {
      await remoteWorkApi.removeRun(id);
      onclose();
    } catch (e) {
      toasts.error('Couldn’t delete the run', loadErrorText(e));
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={run ? `${run.repo_name} on ${run.computer_name}` : 'Run on another Mac'} width={860} {onclose}>
  <div class="rv">
    <LoadState what="the run" variant="panel" {loading} {error} empty={!run} onretry={() => (retry += 1)} rows={6}>
      {#if run && word}
        <div class="head">
          <Badge tone={word.tone} live={word.live} label={word.label} status={run.state} testid="run-state" />
          {#if run.by_agent}<Badge variant="outline" label="Agent" title="An agent asked for this run" />{/if}
          <span class="dim">{#if secs != null}{formatDuration(secs)}{' · '}{/if}started <RelTime iso={run.created_at} />{#if sentLine(run)}{' · '}{sentLine(run)}{/if}</span>
        </div>
        <div class="cmd"><code dir="ltr">{run.command}</code>
          <button class="icon-btn" aria-label="Copy the command" title="Copy command" onclick={() => run && void copyWithToast(run.command, 'Command')}><Icon name="copy" size={13} /></button></div>
        {#if run.reconnecting_since && !ended}
          <Notice tone="warn" title="{run.computer_name} doesn’t answer" testid="run-reconnecting"
            action={busy ? undefined : { label: 'Stop waiting…', onclick: () => void cancel(true) }}>
            Since <RelTime iso={run.reconnecting_since} />. The command goes on there, and Otto picks it up again by itself. It is never started twice.
          </Notice>
        {/if}
        {#if run.error}
          <p class="why" class:bad={run.state === 'failed'}>{run.error}</p>
        {/if}
        {#if sandboxMayBeWhy(run, text)}
          <p class="dim" data-testid="run-sandbox-hint">“Operation not permitted” can come from the sandbox commands run in on that Mac. <a href={SANDBOX_GUIDE} onclick={onclose}>What does not work there</a></p>
        {/if}
        {#if run.files.length}
          <section aria-labelledby="rv-files">
            <h3 id="rv-files">Result files</h3>
            <ul>
              {#each run.files as f, n (f.path)}
                <li><bdi class="mono" dir="ltr">{f.path}</bdi><span class="dim">{formatBytes(f.bytes)}</span>
                  <button class="btn small" disabled={saving !== -2} onclick={() => void save(n, f.path)} aria-label="Save {f.path}">{saving === n ? 'Saving…' : 'Save…'}</button></li>
              {/each}
            </ul>
          </section>
        {:else if run.state === 'done' && run.results.length}
          <p class="dim">No file matched {run.results.join(', ')}.</p>
        {/if}
        <section class="out" aria-label="Output">
          {#if from > 0 || raw.length >= OUTPUT_KEPT * 0.9}<p class="dim">The end of a long output. Save it to read all of it.</p>{/if}
          <div class="term" bind:this={box} dir="ltr" role="textbox" aria-readonly="true" aria-multiline="true" tabindex="0" aria-label="Command output" data-testid="run-output"
            onscroll={(e) => { const b = e.currentTarget; stuck = b.scrollHeight - b.scrollTop - b.clientHeight < 24; }}>{text || (ended ? 'The command wrote nothing.' : run.state === 'queued' ? 'Other commands run first.' : 'Waiting for output…')}</div>
          {#if !stuck && !ended}<button class="btn small jump" onclick={() => { stuck = true; if (box) box.scrollTop = box.scrollHeight; }}>Jump to the end</button>{/if}
        </section>
      {/if}
    </LoadState>
  </div>
  {#snippet footer()}
    {#if run && ended && !phoneDevice.isPairedPhone}<button class="btn danger lead" disabled={busy} onclick={() => void forget()}>Delete…</button>{/if}
    {#if run && run.output_bytes > 0}<button class="btn" disabled={saving !== -2} onclick={() => void saveOutput()}>{saving === -1 ? 'Saving…' : 'Save output…'}</button>{/if}
    {#if run && !ended && !run.reconnecting_since}<button class="btn danger" disabled={busy || run.cancelling} onclick={() => void cancel(false)}>{run.cancelling ? 'Canceling…' : 'Cancel run…'}</button>{/if}
    {#if run && ended && onagain && !phoneDevice.isPairedPhone}{@const r = run}<button class="btn" onclick={() => onagain(r)}>Run again…</button>{/if}
    <button class="btn primary" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .rv { display: flex; flex-direction: column; gap: 10px; min-block-size: 0; }
  .head { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .cmd { display: flex; align-items: flex-start; gap: 6px; min-inline-size: 0; }
  .cmd code { flex: 1; min-inline-size: 0; max-block-size: 96px; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--fs-s); }
  .dim { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .why { margin: 0; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .why.bad { color: var(--danger); }
  h3 { margin: 0 0 6px; font-size: var(--fs-s); font-weight: 600; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; max-block-size: 160px; overflow-y: auto; }
  li { display: flex; align-items: center; gap: 10px; min-inline-size: 0; }
  li bdi { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .mono { font-family: var(--font-mono); }
  .out { position: relative; display: flex; flex-direction: column; gap: 6px; }
  .term {
    margin: 0;
    padding: 10px 12px;
    block-size: min(420px, 48vh);
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .jump { position: absolute; inset-block-end: 10px; inset-inline-end: 18px; }
  .lead { margin-inline-end: auto; }
</style>
